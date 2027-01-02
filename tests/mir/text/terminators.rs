// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The text form of a terminator reads back to the terminator it was printed
//! from, its spans aside: a branch, a call with its argument modes and
//! flags, a call through a vtable slot and a kernel launch with its
//! captures. A list a body holds empty reads back empty.

use super::statements::PROGRAM;
use super::{bodies, runtime};
use miri::mir::analysis::heap_effects::call_flags;
use miri::mir::text::{parse_terminator, print_terminator, terminator_without_spans};
use miri::mir::{Body, Terminator, TerminatorKind};

/// Asserts each terminator of `bodies` prints and reads back, and returns
/// them.
fn assert_terminators_read_back(bodies: &[Body]) -> Vec<Terminator> {
    let terminators: Vec<Terminator> = (bodies.iter())
        .flat_map(|body| {
            body.basic_blocks
                .iter()
                .filter_map(|b| b.terminator.clone())
        })
        .collect();
    for terminator in &terminators {
        let printed = print_terminator(terminator)
            .unwrap_or_else(|why| panic!("{terminator:?} prints: {why:?}"));
        let parsed =
            parse_terminator(&printed, &runtime).unwrap_or_else(|e| panic!("`{printed}`: {e}"));
        assert_eq!(
            parsed,
            terminator_without_spans(terminator),
            "`{printed}` reads back"
        );
    }
    terminators
}

#[test]
fn every_terminator_of_a_program_reads_back() {
    let terminators = assert_terminators_read_back(&bodies(PROGRAM));
    let has = |is: fn(&TerminatorKind) -> bool| terminators.iter().any(|t| is(&t.kind));
    assert!(
        has(|k| matches!(k, TerminatorKind::SwitchInt { .. })),
        "a branch"
    );
    assert!(
        has(|k| matches!(k, TerminatorKind::Call { arg_modes, .. } if !arg_modes.is_empty())),
        "a call with modes"
    );
    assert!(has(|k| matches!(k, TerminatorKind::Return)), "a return");
}

/// The exchange a `gpu frame` makes between its passes is marked as a step of
/// it, and one outside a frame is not; both marks survive the text.
#[test]
fn an_exchange_of_two_device_buffers_reads_back_with_its_place_in_the_frame() {
    let source = "
use system.memory

fn main()
    gpu var a = [1, 2]
    gpu var b = [3, 4]
    gpu frame
        forall i in 0..2
            b[i] = a[i] + 1
        swap(out a, out b)
    swap(out a, out b)
";
    let exchanges = |t: &&Terminator| match &t.kind {
        TerminatorKind::Call { func, .. } => {
            func.called_runtime_name() == Some("miri_gpu_exchange")
        }
        _ => false,
    };
    let in_frame: Vec<bool> = assert_terminators_read_back(&bodies(source))
        .iter()
        .filter(exchanges)
        .map(|t| call_flags(t).frame_step)
        .collect();
    assert_eq!(in_frame, [true, false]);
}

#[test]
fn a_call_through_a_vtable_slot_reads_back() {
    let source = "
trait Shape
    fn area() int

class Square implements Shape
    var k int
    fn init(k int)
        self.k = k
    fn area() int: self.k * self.k

fn total(s Shape) int: s.area()

fn main()
    println(f\"{total(Square(3))}\")
";
    let terminators = assert_terminators_read_back(&bodies(source));
    let virtual_call = |t: &Terminator| matches!(t.kind, TerminatorKind::VirtualCall { .. });
    assert!(
        terminators.iter().any(virtual_call),
        "the trait call is through a slot"
    );
}

#[test]
fn the_copy_a_write_makes_of_a_shared_value_reads_back_marked() {
    let source = "
use system.collections.list

fn main()
    var c = List([List([1])])
    var d = c
    d[0].push(5)
    println(f\"{c[0].length()} {d[0].length()}\")
";
    let terminators = assert_terminators_read_back(&bodies(source));
    let unshares =
        |t: &Terminator| matches!(&t.kind, TerminatorKind::Call { flags, .. } if flags.unshares);
    let marked = terminators.iter().filter(|t| unshares(t)).count();
    assert_eq!(
        marked, 2,
        "the outer list and the element written are each copied marked"
    );
}

#[test]
fn a_kernel_launch_reads_back() {
    let source = "
use system.gpu

fn main()
    gpu var out = Array<int, 8>()
    gpu let src = [1, 2, 3, 4, 5, 6, 7, 8]
    gpu forall i in 0..8
        out[i] = src[i] * 2
    let host = out
    println(f\"{host[7]}\")
";
    let terminators = assert_terminators_read_back(&bodies(source));
    let launch = |t: &Terminator| matches!(t.kind, TerminatorKind::GpuLaunch { .. });
    assert!(terminators.iter().any(launch), "the forall is a launch");
}

#[test]
fn a_malformed_terminator_is_an_error_at_its_line_and_column() {
    let error =
        parse_terminator("switch copy _1 to [0: bb1] bb2", &runtime).expect_err("no `otherwise`");
    assert!(error.message.contains("expected `otherwise`"), "{error}");
    assert_eq!((error.line, error.column), (1, 28), "{error}");
    let error = parse_terminator("call _0 = copy _1() flags [loud] -> bb1", &runtime)
        .expect_err("an unknown flag");
    assert!(error.message.contains("expected `quiet`"), "{error}");
}

/// The fields a call's callee may overwrite read back, and so does a callee
/// overwriting none, which is not one nothing is known of.
#[test]
fn what_a_call_overwrites_reads_back() {
    let source = "
class Node
    public var val int
    fn drop()
        println(\"dropped\")

class Probe
    public var count int
    public var held Node

    fn replaced(n Node)
        self.held = Node(n.val)

    fn counted(n Node)
        self.count = self.count + n.val

fn main()
    var p = Probe(count: 0, held: Node(1))
    let n = Node(2)
    p.replaced(n)
    p.counted(n)
";
    let terminators = assert_terminators_read_back(&bodies(source));
    let overwritten: Vec<Vec<usize>> = (terminators.iter())
        .filter_map(|terminator| call_flags(terminator).overwrites)
        .map(|fields| fields.iter().collect())
        .collect();
    assert!(overwritten.contains(&vec![1]), "{overwritten:?}");
    assert!(overwritten.contains(&Vec::new()), "{overwritten:?}");
}

/// The fields of what its closures captured that a call may overwrite read
/// back beside those of its receiver.
#[test]
fn what_the_closures_of_a_call_overwrite_reads_back() {
    let source = "
class Node
    public var val int
    fn drop()
        println(\"dropped\")

class Probe
    public var count int
    public var held Node

    fn replaced(v int)
        self.held = Node(v)

fn calls(f fn())
    f()

fn main()
    var p = Probe(count: 0, held: Node(1))
    calls(fn(): p.replaced(2))
";
    let terminators = assert_terminators_read_back(&bodies(source));
    let overwritten: Vec<Vec<usize>> = (terminators.iter())
        .filter_map(|terminator| call_flags(terminator).closures_overwrite)
        .map(|fields| fields.iter().collect())
        .collect();
    assert_eq!(overwritten, [vec![1]]);
}
