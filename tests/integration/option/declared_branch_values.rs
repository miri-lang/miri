// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The branches of an `if` or a `match` read as a value are each held at the
//! type declared for the place the value goes to: a bare value beside a `None`
//! is the declared optional's `Some`, a narrower number is widened, and two
//! subclasses meet at the declared base class. The same branches ending a
//! function body as an `if` statement, where each is checked alone, give the
//! same values.

use super::utils::*;

#[test]
fn a_tail_match_wraps_a_bare_arm_beside_none_as_a_tail_if_does() {
    assert_heap_guard_output(
        r#"
fn by_match(letter String) int?
    match letter
        "B": 1
        _: None

fn by_if(letter String) int?
    if letter == "B": 1
    else: None

fn main()
    println(f"{by_match('B')} {by_match('x')} {by_if('B')} {by_if('x')}")
"#,
        "Some(1) None Some(1) None",
    );
}

#[test]
fn every_place_that_declares_an_optional_wraps_a_bare_branch() {
    assert_heap_guard_output(
        r#"
fn returned(c bool) int?
    return 1 if c else None

fn body(c bool) int?: if c: 2 else: None

fn shown(x int?) String: f"{x}"

fn main()
    let c = true
    let bound int? = match c
        true: 3
        false: None
    var assigned int? = None
    assigned = match c
        true: 4
        false: None
    let passed = shown(if c: 5 else: None)
    let listed [int?; 2] = [if c: 7 else: None, if c: None else: 8]
    let made = fn(c bool) int?: if c: 9 else: None
    println(f"{returned(c)} {body(c)} {bound} {assigned} {passed}")
    println(f"{listed[0]} {listed[1]} {made(c)} {made(false)}")
"#,
        "Some(1) Some(2) Some(3) Some(4) Some(5)\nSome(7) None Some(9) None",
    );
}

#[test]
fn bare_some_and_none_arms_mix_in_every_order() {
    assert_heap_guard_output(
        r#"
fn bare_first(n int) int?
    match n
        0: n + 10
        1: Some(11)
        2: None
        _: n * 2

fn none_first(n int) int?
    match n
        0: None
        1: n + 10
        _: Some(12)

fn some_first(n int) int?
    match n
        0: Some(10)
        1: n + 10
        _: None

fn main()
    for n in 0..4
        println(f"{bare_first(n)} {none_first(n)} {some_first(n)}")
"#,
        "Some(10) None Some(10)\nSome(11) Some(11) Some(11)\nNone Some(12) None\nSome(6) Some(12) None",
    );
}

#[test]
fn a_generic_function_wraps_a_bare_arm_of_its_parameter() {
    assert_heap_guard_output(
        r#"
fn keep<T>(value T, c bool) T?
    match c
        true: value
        false: None

fn main()
    println(f"{keep(5, true)} {keep(5, false)} {keep('a' + 'b', true)} {keep('a' + 'b', false)}")
"#,
        "Some(5) None Some(ab) None",
    );
}

#[test]
fn a_counted_bare_arm_has_one_holder_per_value() {
    assert_heap_guard_output(
        r#"
class Box
    var label String
    fn init(label String)
        self.label = label

fn named(n int, held String) String?
    match n
        0: held
        1: held + "!"
        _: None

fn boxed(n int, held Box) Box?
    return match n
        0: held
        1: Box("new" + "!")
        _: None

fn main()
    let s = "a" + "b"
    let b = Box("c" + "d")
    for n in 0..3
        let shown = (boxed(n, b) ?? Box("-")).label
        println(f"{named(n, s)} {shown}")
    println(f"{s} {b.label}")
"#,
        "Some(ab) cd\nSome(ab!) new!\nNone -\nab cd",
    );
}

#[test]
fn a_resource_in_a_bare_branch_is_dropped_once_where_its_owner_ends() {
    assert_heap_guard_output(
        r#"
class Token
    var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"drop {self.id}")

fn made(n int) Token?
    match n
        0: None
        _: Token(n)

fn handed(c bool) Token?
    let t = Token(7)
    return t if c else None

fn looked_at(t Token?) int
    match t
        Some(v): v.id
        None: 0

fn main()
    let a = made(1)
    let b = made(0)
    println("made")
    let held = handed(true)
    println("held")
    let gone = handed(false)
    let lent = Token(5)
    println(f"{looked_at(lent if lent.id == 5 else None)}")
    println("end")
"#,
        "made\nheld\ndrop 7\n5\nend\ndrop 5\ndrop 7\ndrop 1",
    );
}

#[test]
fn a_nested_if_or_match_arm_is_held_at_the_declared_optional() {
    assert_heap_guard_output(
        r#"
fn pick(a int, c bool) int?
    match a
        1:
            let k = a * 10
            if c: k
            else: None
        2: match c
            true: 7
            false: None
        3: if c: 8 else: 9
        _: None

fn main()
    println(f"{pick(1, true)} {pick(1, false)} {pick(2, true)} {pick(2, false)}")
    println(f"{pick(3, true)} {pick(3, false)} {pick(4, true)}")
"#,
        "Some(10) None Some(7) None\nSome(8) Some(9) None",
    );
}

#[test]
fn a_number_arm_takes_the_payload_width_and_is_range_checked_there() {
    assert_heap_guard_output(
        r#"
fn small(n int) i8?
    match n
        0: 100
        1: -100
        _: None

fn every_bare(n int) i8?
    match n
        0: 100
        _: 5

fn half(n int) f32?
    return 0.5 if n == 0 else None

fn main()
    println(f"{small(0)} {small(1)} {small(2)} {every_bare(0)} {every_bare(1)} {half(0)}")
"#,
        "Some(100) Some(-100) None Some(100) Some(5) Some(0.5)",
    );
    assert_compiler_error(
        r#"
fn small(n int) i8?
    match n
        0: 300
        _: None

fn main()
    println(f"{small(0)}")
"#,
        "out of range for i8",
    );
}

#[test]
fn a_collection_arm_is_built_at_the_declared_payload() {
    assert_heap_guard_output(
        r#"
fn row(c bool) [i8?; 2]?
    match c
        true: [1, None]
        false: None

fn pair(c bool) (int, String?)?
    return (1, None) if c else None

fn main()
    let declared [i8?; 2]? = [3, None]
    for c in [true, false]
        match row(c)
            Some(r): println(f"{r[0]} {r[1]}")
            None: println("no row")
        match pair(c)
            Some((n, s)): println(f"{n} {s}")
            None: println("no pair")
    match declared
        Some(r): println(f"{r[0]} {r[1]}")
        None: println("none")
"#,
        "Some(1) None\n1 None\nno row\nno pair\nSome(3) None",
    );
}

#[test]
fn a_bare_arm_one_layer_short_of_a_nested_optional_gains_one_layer() {
    assert_heap_guard_output(
        r#"
fn texts(n int, s String) Option<String?>
    match n
        0: Some(Some("a" + s))
        1: Some("b" + s)
        2: "c" + s
        _: None

fn numbers(n int) Option<int?>
    match n
        0: 4
        1: Some(5)
        _: None

fn main()
    for n in 0..4
        println(f"{texts(n, 'x')} {numbers(n)}")
"#,
        "Some(Some(ax)) Some(Some(4))\nSome(Some(bx)) Some(Some(5))\nSome(Some(cx)) None\nNone None",
    );
}

#[test]
fn arms_of_two_subclasses_meet_at_the_declared_base_or_trait() {
    assert_heap_guard_output(
        r#"
trait Shape
    fn area() int

class Square implements Shape
    fn area() int: 2

class Named implements Shape
    var name String
    fn init(name String)
        self.name = name
    fn area() int: self.name.length()

class Animal
    var legs int
    fn init(legs int)
        self.legs = legs
    fn noise() String: "none"

class Dog extends Animal
    fn init()
        super.init(4)
    fn noise() String: "woof"

class Bird extends Animal
    fn init()
        super.init(2)
    fn noise() String: "tweet"

fn shape(n int) Shape?
    match n
        0: Square()
        1: Named("a" + "bc")
        _: None

fn animal(c bool) Animal
    match c
        true: Dog()
        false: Bird()

fn main()
    for n in 0..3
        match shape(n)
            Some(s): println(f"{s.area()}")
            None: println("no shape")
    println(f"{animal(true).noise()} {animal(false).noise()} {animal(false).legs}")
"#,
        "2\n3\nno shape\nwoof tweet 2",
    );
}

#[test]
fn narrower_arms_are_widened_to_the_declared_number() {
    assert_heap_guard_output(
        r#"
fn declared(n int, small i8, byte u8, wide int) int
    match n
        0: small
        1: byte
        _: wide

fn main()
    let wide int = 1000
    let byte u8 = 200
    let small i8 = -5
    println(f"{declared(0, small, byte, wide)} {declared(1, small, byte, wide)} {declared(2, small, byte, wide)}")
"#,
        "-5 200 1000",
    );
}

#[test]
fn a_narrower_branch_joining_a_wider_one_keeps_its_value() {
    assert_heap_guard_output(
        r#"
fn main()
    let wide int = 1000
    let byte u8 = 200
    let single f32 = 1.5
    let double float = 2.5
    let narrow_optional i8? = -5
    let wide_optional int? = wide
    let c = false
    let number = if c: wide else: byte
    let fraction = double if c else single
    let optional = match c
        true: wide_optional
        false: narrow_optional
    let wrapped = match c
        true: wide_optional
        false: byte
    println(f"{number} {fraction} {optional} {wrapped}")
"#,
        "200 1.5 Some(-5) Some(200)",
    );
}

#[test]
fn a_branch_the_declared_type_cannot_hold_is_refused_against_it() {
    let diagnostic = assert_refused_at(
        r#"
fn pick(c bool) int?
    match c
        true: "s"
        false: None

fn main()
    println(f"{pick(true)}")
"#,
        "MER_TYP_002",
        "true: \"s\"",
    );
    assert!(
        diagnostic.message.contains("expected int?, got String"),
        "the refusal names the declared type: {}",
        diagnostic.message
    );
}

#[test]
fn a_statement_before_the_value_of_an_arm_is_built_at_no_declared_type() {
    assert_runs_with_output(
        r#"
fn main()
    let c = 1
    let x [i8; 1] = match c
        1:
            [300]
            [1]
        _: [2]
    println(f"{x[0]}")
"#,
        "1",
    );
}

/// A refused arm of the `match` ending a generic function is the one error:
/// the value of the whole `match` is then taken at the declared type, not
/// refused a second time as the function's result.
#[test]
fn a_refused_arm_ending_a_generic_function_is_reported_once() {
    let result = crate::utils::miri_check(
        r#"
struct Box<T>
    v T

fn made() Box<int>
    Box(5)

fn pick<T>(x T, k int) Box<T>
    match k
        0: made()
        _: Box(x)

fn main()
    let b = pick("s", 1)
    println(f"{b.v}")
"#,
    );
    let output = result.output();
    assert!(
        output.contains("Match branch types mismatch: expected Box<T>, got Box<int>"),
        "{output}"
    );
    assert_eq!(output.matches("error[").count(), 1, "{output}");
}
