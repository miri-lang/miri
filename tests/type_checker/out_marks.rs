// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! The `out` a call spells before an argument its callee writes: refused when
//! missing (MER_TYP_108), refused where the callee writes nothing
//! (MER_TYP_109), for every kind of callee.

use super::utils::{type_checker_errors, type_checker_test};
use miri::error::compiler::CompilerError;
use miri::pipeline::Pipeline;

const NOT_SPELLED: &str = "MER_TYP_108";
const NOT_DECLARED: &str = "MER_TYP_109";

/// The code and the source text of every refusal of `source`.
fn refusals(source: &str) -> Vec<(String, String)> {
    let errors = match Pipeline::new().frontend(source) {
        Ok(_) => return Vec::new(),
        Err(CompilerError::TypeErrors { errors, .. }) => errors,
        Err(other) => panic!("expected type errors or success, got {other:?}"),
    };
    (errors.iter())
        .map(|error| {
            let code = error.kind.properties().code.as_str();
            let text = &source[error.span.start..error.span.end];
            (code.to_string(), text.to_string())
        })
        .collect()
}

/// Asserts `source` is refused once per element of `places`, each time with
/// `code` and at that text, and with nothing else.
fn assert_refused_at_each(source: &str, code: &str, places: &[&str]) {
    let expected: Vec<(String, String)> = (places.iter())
        .map(|place| (code.to_string(), place.to_string()))
        .collect();
    assert_eq!(refusals(source), expected, "{source}");
}

/// A callee of every kind that declares an `out` parameter: the declarations,
/// what `main` holds before the call, and the call around its `{}`.
const WRITING_CALLEES: &[(&str, &str, &str)] = &[
    ("fn bump(n out int)\n    n += 1\n", "    var k = 1\n", "bump({}k)"),
    (
        "class C\n    var at int\n    fn bump(n out int)\n        n += self.at\n",
        "    var k = 1\n    let c = C(at: 1)\n",
        "c.bump({}k)",
    ),
    (
        "class C\n    var at int\n    public static fn bump(n out int)\n        n += 1\n",
        "    var k = 1\n",
        "C.bump({}k)",
    ),
    (
        "trait Steps\n    fn bump(n out int)\n\nclass C implements Steps\n    var at int\n    public fn bump(n out int)\n        n += self.at\n\nfn held() Steps\n    return C(at: 1)\n",
        "    var k = 1\n    let s = held()\n",
        "s.bump({}k)",
    ),
    (
        "fn same<T>(n out T, v T)\n    n = v\n",
        "    var k = 1\n",
        "same({}k, 2)",
    ),
    (
        "fn bump(n out int)\n    n += 1\n",
        "    var k = 1\n    let step = bump\n",
        "step({}k)",
    ),
    (
        "fn bump(n out int)\n    n += 1\n",
        "    var k = 1\n    let step fn(out int) = bump\n",
        "step({}k)",
    ),
    (
        "struct Ops\n    step fn(n out int)\n\nfn bump(n out int)\n    n += 1\n",
        "    var k = 1\n    let ops = Ops(step: bump)\n",
        "ops.step({}k)",
    ),
    (
        "fn bump(n out int)\n    n += 1\n\nfn give() fn(out int)\n    return bump\n",
        "    var k = 1\n",
        "give()({}k)",
    ),
    (
        "type Step is fn(out int)\n\nfn bump(n out int)\n    n += 1\n\nfn give() Step\n    return bump\n",
        "    var k = 1\n    let step = give()\n",
        "step({}k)",
    ),
    (
        "",
        "    var k = 1\n    let step = fn(n out int): n += 1\n",
        "step({}k)",
    ),
    (
        "class C\n    var at int\n    fn init(n out int)\n        self.at = n\n        n += 1\n",
        "    var k = 1\n",
        "let c = C({}k)",
    ),
    (
        "enum Shape\n    Dot\n    fn bump(n out int)\n        n += 1\n",
        "    var k = 1\n    let s = Shape.Dot\n",
        "s.bump({}k)",
    ),
];

/// The program of one row of [`WRITING_CALLEES`], the call marked with `mark`.
fn program((declared, held, call): &(&str, &str, &str), mark: &str) -> String {
    format!(
        "{declared}\nfn main()\n{held}    {}\n    println(f\"{{k}}\")\n",
        call.replace("{}", mark)
    )
}

#[test]
fn every_callee_writing_its_argument_is_accepted_when_the_call_says_so() {
    for row in WRITING_CALLEES {
        let source = program(row, "out ");
        let unexpected: Vec<_> = (refusals(&source).into_iter())
            .filter(|(code, _)| code == NOT_SPELLED || code == NOT_DECLARED)
            .collect();
        assert!(unexpected.is_empty(), "{source}\n{unexpected:?}");
    }
}

#[test]
fn every_callee_writing_its_argument_is_refused_when_the_call_does_not_say_so() {
    for row in WRITING_CALLEES {
        let source = program(row, "");
        let marked: Vec<_> = (refusals(&source).into_iter())
            .filter(|(code, _)| code == NOT_SPELLED)
            .collect();
        assert_eq!(
            marked,
            [(NOT_SPELLED.to_string(), "k".to_string())],
            "{source}"
        );
    }
}

#[test]
fn each_place_handed_over_unmarked_is_refused_where_it_is_written() {
    assert_refused_at_each(
        r#"
use system.collections.list

class Cell
    var n int

fn step(a out int, by int, b out int)
    a += by
    b += by

fn main()
    var xs = List([1, 2])
    var c = Cell(n: 1)
    step(xs[0], 1, c.n)
    println(f"{xs[0]} {c.n}")
"#,
        NOT_SPELLED,
        &["xs[0]", "c.n"],
    );
}

#[test]
fn a_call_written_inside_another_expression_is_refused_too() {
    assert_refused_at_each(
        r#"
fn bump(n out int) int
    n += 1
    return n

fn main()
    var k = 1
    let a = bump(k) + 1
    if bump(k) > 2: println("more")
    println(f"{a} {bump(k)}")
"#,
        NOT_SPELLED,
        &["k", "k", "k"],
    );
}

#[test]
fn a_kernel_launched_without_the_mark_is_refused() {
    let launch = |argument: &str| {
        format!(
            "
use system.gpu
use system.collections.array

gpu fn fill(src Array<int, 4>, dst out Array<int, 4>)
    dst[kernel.global_idx.x] = src[kernel.global_idx.x]

fn main()
    gpu let src = [1, 2, 3, 4]
    gpu var dst = Array<int, 4>()
    fill({argument}).launch(Dim3(4, 1, 1), Dim3(1, 1, 1))
"
        )
    };
    type_checker_test(&launch("src, out dst"));
    assert_refused_at_each(&launch("src, dst"), NOT_SPELLED, &["dst"]);
    assert_refused_at_each(&launch("out src, out dst"), NOT_DECLARED, &["out src"]);
}

#[test]
fn a_function_called_from_device_code_is_held_to_the_same_rule() {
    let source = "
fn bump(n out int)
    n += 1

fn main()
    gpu var dst = [0, 1, 2, 3]
    gpu forall i in 0..4
        bump(dst[i])
";
    assert_refused_at_each(source, NOT_SPELLED, &["dst[i]"]);
}

#[test]
fn an_argument_the_callee_only_reads_is_refused_when_marked() {
    for (declared, call, place) in [
        (
            "fn show(n int)\n    println(f\"{n}\")\n",
            "show(out k)",
            "out k",
        ),
        (
            "class C\n    var at int\n    fn show(n int)\n        println(f\"{n + self.at}\")\n",
            "C(at: 1).show(out k)",
            "out k",
        ),
        (
            "fn same<T>(v T) T\n    return v\n",
            "let s = same(out k)",
            "out k",
        ),
        (
            "class C\n    var at int\n    fn init(n int)\n        self.at = n\n",
            "let c = C(out k)",
            "out k",
        ),
        (
            "enum Shape\n    Dot(int)\n",
            "let s = Shape.Dot(out k)",
            "out k",
        ),
        ("", "let s = Some(out k)", "out k"),
        (
            "use system.collections.list\n",
            "let s = List([1]).contains(out k)",
            "out k",
        ),
    ] {
        let source =
            format!("{declared}\nfn main()\n    var k = 1\n    k += 1\n    {call}\n    println(f\"{{k}}\")\n");
        assert_refused_at_each(&source, NOT_DECLARED, &[place]);
    }
}

#[test]
fn a_receiver_the_method_writes_carries_no_mark() {
    type_checker_test(
        r#"
use system.collections.list

class Counter
    var n int
    fn bump()
        self.n += 1

fn main()
    var c = Counter(n: 1)
    var xs = List([1])
    c.bump()
    xs.push(c.n)
    println(f"{xs.length()}")
"#,
    );
}

#[test]
fn an_argument_past_the_last_parameter_is_refused_as_one_and_not_for_its_mark() {
    let errors = type_checker_errors(
        "fn show(n int)\n    println(f\"{n}\")\n\nfn main()\n    var k = 1\n    k += 1\n    show(1, out k)\n",
    );
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(!errors[0].contains("'out'"), "{errors:?}");
}

/// A place the call may not take is refused for that alone: the repair of the
/// place replaces the argument, and says `out` itself.
#[test]
fn a_value_no_call_can_write_is_not_refused_for_its_mark_as_well() {
    let source = "fn bump(n out int)\n    n += 1\n\nfn main()\n    bump(5)\n";
    assert_refused_at_each(source, "MER_TYP_054", &["5"]);
}

/// A function type may leave its parameters unnamed, and a refusal then names
/// the one it is about by its position.
#[test]
fn a_parameter_a_function_type_leaves_unnamed_is_named_by_its_position() {
    let source = "fn run(write fn(int, out int), read fn(int, int))\n    var k = 1\n    write(1, k)\n    read(1, out k)\n    write(1, out 5)\n\nfn main()\n    println(\"x\")\n";
    let errors = type_checker_errors(source);
    assert_eq!(errors.len(), 3, "{errors:?}");
    for (error, says) in errors.iter().zip([
        "'write' declares the parameter #2 'out'",
        "the parameter #2 of 'read' is not declared 'out'",
        "'out' parameter #2 is handed a value",
    ]) {
        assert!(error.contains(says), "{error}");
    }
}
