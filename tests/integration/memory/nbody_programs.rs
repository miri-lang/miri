// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! An n-body program the ownership tests and the MIR optimization tests both
//! run: a list of bodies replaced by each step computed from it.

/// An n-body step: every pair of bodies pulls on each other by the inverse
/// square of their distance, then every body moves by its velocity. `NAME` is
/// the function's name, so one program can hold two copies of it.
pub(crate) const NBODY_STEP: &str = r#"
fn NAME(start [Body], dt float) [Body]
    var bodies = start
    let n = bodies.length()
    for i in 0..n:
        for j in i + 1..n:
            let dx = bodies[i].x - bodies[j].x
            let dy = bodies[i].y - bodies[j].y
            let d2 = dx * dx + dy * dy
            let mag = dt / (d2 * sqrt(d2))
            let mi = bodies[i].mass * mag
            let mj = bodies[j].mass * mag
            bodies[i].vx = bodies[i].vx - dx * mj
            bodies[i].vy = bodies[i].vy - dy * mj
            bodies[j].vx = bodies[j].vx + dx * mi
            bodies[j].vy = bodies[j].vy + dy * mi
    for i in 0..n:
        bodies[i].x = bodies[i].x + dt * bodies[i].vx
        bodies[i].y = bodies[i].y + dt * bodies[i].vy
    return bodies
"#;

/// The bodies, how they start, and the checksum a run reports.
pub(crate) const NBODY_SYSTEM: &str = r#"
use system.io
use system.math
use system.collections.list

struct Body
    x float
    y float
    vx float
    vy float
    mass float

fn initial_bodies() [Body]
    List([
        Body(x: 0.0, y: 0.0, vx: 0.0, vy: 0.0, mass: 10.0),
        Body(x: 1.0, y: 0.0, vx: 0.0, vy: 3.0, mass: 0.1),
        Body(x: -2.0, y: 0.5, vx: 0.5, vy: -2.0, mass: 0.2),
        Body(x: 0.0, y: 3.0, vx: -1.5, vy: 0.0, mass: 0.05)
    ])

fn checksum(bodies [Body]) float
    var sum = 0.0
    for b in bodies
        sum = sum + b.x + b.y
    return sum
"#;

/// `steps` n-body steps, each result replacing the list it was computed from.
pub(crate) fn nbody_owned(steps: usize) -> String {
    format!(
        "{NBODY_SYSTEM}\n{}\nfn main()\n    var bodies = initial_bodies()\n    for s in 0..{steps}:\n        bodies = advance(bodies, 0.001)\n    println(f\"checksum {{checksum(bodies)}}\")\n",
        NBODY_STEP.replace("NAME", "advance"),
    )
}
