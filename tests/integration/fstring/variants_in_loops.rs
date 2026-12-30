// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An enum value rendered into an f-string inside a loop. Each pass builds
//! the rendered text afresh and releases it at the end of the pass; the
//! check for a corrupt discriminant beside the rendering never returns, so
//! no path runs from it into the text the next pass reads.

use super::utils::*;

#[test]
fn an_enum_renders_on_every_pass_of_a_for_loop() {
    assert_runs_with_output(
        r#"
enum Phase
    Waiting
    Flying

fn main()
    let p = Phase.Flying
    for i in 0..2
        println(f"{p}")
"#,
        "Flying\nFlying\n",
    );
}

#[test]
fn a_payload_enum_renders_on_every_pass_of_a_loop() {
    assert_runs_with_output(
        r#"
enum Shape
    Dot
    Circle(float)
    Label(String)

fn main()
    let shape = Shape.Label("tag")
    let round = Shape.Circle(1.5)
    for i in 0..2
        println(f"{shape} {round}")
"#,
        "Label(tag) Circle(1.5)\nLabel(tag) Circle(1.5)\n",
    );
}

#[test]
fn an_enum_renders_on_every_pass_of_a_while_loop() {
    assert_runs_with_output(
        r#"
enum Phase
    Waiting
    Flying

fn main()
    let p = Phase.Flying
    var n = 0
    while n < 2
        println(f"{p}")
        n = n + 1
"#,
        "Flying\nFlying\n",
    );
}

#[test]
fn an_enum_renders_on_every_pass_of_a_nested_loop() {
    assert_runs_with_output(
        r#"
enum Phase
    Waiting
    Flying

fn main()
    let p = Phase.Waiting
    for i in 0..2
        for j in 0..2
            println(f"{p} {i}{j}")
"#,
        "Waiting 00\nWaiting 01\nWaiting 10\nWaiting 11\n",
    );
}

#[test]
fn two_enum_holes_render_on_every_pass_of_a_loop() {
    assert_runs_with_output(
        r#"
enum Phase
    Waiting
    Flying

fn main()
    let first = Phase.Waiting
    let second = Phase.Flying
    for i in 0..2
        println(f"{first} then {second}")
"#,
        "Waiting then Flying\nWaiting then Flying\n",
    );
}

#[test]
fn an_enum_read_from_a_struct_field_renders_on_every_pass_of_a_loop() {
    assert_runs_with_output(
        r#"
enum Phase
    Waiting
    Flying

struct Bird
    name String
    phase Phase

fn main()
    let bird = Bird(name: "kite", phase: Phase.Flying)
    for i in 0..2
        println(f"{bird.name} {bird.phase}")
"#,
        "kite Flying\nkite Flying\n",
    );
}

#[test]
fn an_enum_passed_to_a_function_and_rendered_renders_on_every_pass_of_a_loop() {
    assert_runs_with_output(
        r#"
enum Phase
    Waiting
    Flying

fn describe(phase Phase) String
    f"now {phase}"

fn main()
    let p = Phase.Flying
    for i in 0..2
        println(describe(p))
        println(f"{p}")
"#,
        "now Flying\nFlying\nnow Flying\nFlying\n",
    );
}

#[test]
fn an_optional_and_a_result_render_on_every_pass_of_a_loop() {
    assert_runs_with_output(
        r#"
fn main()
    let found = Some(15)
    let parsed Result<int, String> = Result.Ok(3)
    for i in 0..2
        println(f"{found} {parsed}")
"#,
        "Some(15) Ok(3)\nSome(15) Ok(3)\n",
    );
}
