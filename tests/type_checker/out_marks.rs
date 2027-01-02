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

/// The rows of [`WRITING_CALLEES`] whose parameters have names the call may
/// give, with each call giving them.
fn named_callees() -> Vec<(String, String, String)> {
    (WRITING_CALLEES.iter())
        .filter(|(declared, held, _)| ![declared, held].iter().any(|text| text.contains("fn(out")))
        .map(|(declared, held, call)| {
            let call = call.replace("{}k", "n: {}k").replace(", 2)", ", v: 2)");
            (declared.to_string(), held.to_string(), call)
        })
        .collect()
}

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
fn a_named_argument_is_marked_after_its_name_for_every_callee() {
    let rows = named_callees();
    assert!(rows.len() >= 9, "only {} callees are named", rows.len());
    for (declared, held, call) in &rows {
        let row = (declared.as_str(), held.as_str(), call.as_str());
        assert_eq!(refusals(&program(&row, "out ")), [], "{call}");
        assert_eq!(
            refusals(&program(&row, "")),
            [(NOT_SPELLED.to_string(), "k".to_string())],
            "{call}"
        );
    }
}

/// The refusal of a named argument shows the spelling after its name, and one
/// of a mark nothing asks for names the parameter the argument gives.
#[test]
fn a_named_argument_is_refused_in_its_own_spelling() {
    let program = |call: &str| {
        format!("fn add(count out int, step int)\n    count += step\n\nfn main()\n    var k = 1\n    var j = 2\n    j += k\n    {call}\n    println(f\"{{k}} {{j}}\")\n")
    };
    for (call, code, place, says) in [
        (
            "add(step: 2, count: k)",
            NOT_SPELLED,
            "k",
            "spell 'out' after the argument's name: 'count: out k'",
        ),
        (
            "add(step: out j, count: out k)",
            NOT_DECLARED,
            "out j",
            "the parameter 'step' of 'add' is not declared 'out'",
        ),
    ] {
        let source = program(call);
        assert_eq!(
            refusals(&source),
            [(code.to_string(), place.to_string())],
            "{call}"
        );
        let errors = match Pipeline::new().frontend(&source) {
            Err(CompilerError::TypeErrors { errors, .. }) => errors,
            other => panic!("expected a refusal of {call}, got {other:?}"),
        };
        let properties = errors[0].kind.properties();
        let words = format!("{:?}{:?}", properties.message, properties.help);
        assert!(words.contains(says), "{call}: {words}");
    }
}

/// A named argument no parameter takes, or one a parameter has already, is
/// refused as that and not for its mark.
#[test]
fn a_named_argument_no_parameter_takes_is_not_refused_for_its_mark() {
    for call in [
        "add(out k, 1, count: out k)",
        "add(out k, 1, size: out k)",
        "add(count: out k, step: 1, count: out k)",
        "Held(out k, n: out k)",
    ] {
        let source = format!("fn add(count out int, step int)\n    count += step\n\nclass Held\n    var at int\n    fn init(n out int)\n        self.at = n\n        n += 1\n\nfn main()\n    var k = 1\n    let made = {call}\n    println(f\"{{k}}\")\n");
        let found = refusals(&source);
        assert!(!found.is_empty(), "{call}");
        assert!(
            found
                .iter()
                .all(|(code, _)| code != NOT_SPELLED && code != NOT_DECLARED),
            "{call}: {found:?}"
        );
    }
}

/// A call writes the place it hands to an `out` parameter, so the parameter
/// takes no default, whatever declares it.
#[test]
fn an_out_parameter_with_a_default_is_refused_where_it_is_declared() {
    for declared in [
        "fn f(n out int = 3)\n    n += 1\n",
        "gpu fn f(d out Array<int, 4>, n out int = 3)\n    d[kernel.global_idx.x] = 1\n",
        "class C\n    var at int\n    fn f(n out int = 3)\n        n += self.at\n",
        "class C\n    var at int\n    fn init(n out int = 3)\n        self.at = n\n",
        "class C\n    public static fn f(n out int = 3)\n        n += 1\n",
        "trait T\n    fn f(n out int = 3)\n",
        "trait T\n    fn f(n out int = 3)\n        n += 1\n",
        "abstract class A\n    var at int\n    abstract fn f(n out int = 3)\n",
        "fn g()\n    let f = fn(n out int = 3): n += 1\n    var k = 1\n    f(out k)\n",
        "fn f(n out String = 3)\n    n = \"a\"\n",
        "fn g()\n    fn f(n out int = 3)\n        n += 1\n    var k = 1\n    f(out k)\n",
    ] {
        let source = format!("use system.gpu\nuse system.collections.array\n\n{declared}");
        let found = refusals(&source);
        assert_eq!(found.len(), 1, "{declared}: {found:?}");
        let (code, text) = &found[0];
        assert_eq!(code, "MER_TYP_054", "{declared}");
        assert_eq!(text, "3", "{declared}");
    }
    let refused = type_checker_errors("fn f(n out int = 3)\n    n += 1\n\nfn main()\n    f()\n");
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].contains("a default value is no place"),
        "{refused:?}"
    );
}

/// A function type gives its parameters no defaults, `out` or not.
#[test]
fn a_default_in_a_function_type_does_not_parse() {
    for written in ["fn(n out int = 3)", "fn(n int = 3)"] {
        let source = format!("fn g(f {written})\n    println(\"x\")\n");
        assert!(matches!(
            Pipeline::new().frontend(&source),
            Err(CompilerError::Parser(_))
        ));
    }
}

/// A call leaving out an `out` argument keeps its own refusal.
#[test]
fn an_out_argument_left_out_is_refused_as_missing() {
    let errors = type_checker_errors("fn f(n out int)\n    n += 1\n\nfn main()\n    f()\n");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("Missing argument for parameter 'n'"),
        "{errors:?}"
    );
}

/// Each rule that reads a call's `out` arguments, as a program refused when
/// they are positional, and the code it is refused with; `{a}` and `{b}` stand
/// where a named argument writes its name.
const RULED_CALLS: &[(&str, &str, &str)] = &[
    (
        "one variable twice",
        "fn both(a out int, b out int)\n    a = b\n\nfn main()\n    var k = 1\n    both({a}out k, {b}out k)\n    println(f\"{k}\")\n",
        "MER_TYP_066",
    ),
    (
        "two places in one variable",
        "use system.collections.list\n\nfn both(a out int, b out int)\n    a = b\n\nfn main()\n    var v = List([1, 2])\n    both({a}out v[0], {b}out v[1])\n    println(f\"{v[0]}\")\n",
        "MER_TYP_066",
    ),
    (
        "a value lent beside its own place",
        "fn add(a out int, b int)\n    a += b\n\nfn main()\n    var k = 1\n    add({a}out k, {b}k)\n    println(f\"{k}\")\n",
        "MER_TYP_066",
    ),
    (
        "a value lent beside a place in it",
        "use system.collections.list\n\nfn add(a out int, b List<int>)\n    a += b.length()\n\nfn main()\n    var v = List([1, 2])\n    add({a}out v[0], {b}v)\n    println(f\"{v[0]}\")\n",
        "MER_TYP_066",
    ),
    (
        "a value lent beside its receiver",
        "class Cell\n    var n int\n    fn take(a out World)\n        self.n += a.k\n        a.k = 0\n\nclass World\n    var cell Cell\n    var k int\n\nfn main()\n    var w = World(cell: Cell(n: 1), k: 2)\n    w.cell.take({a}out w)\n    println(f\"{w.k}\")\n",
        "MER_TYP_066",
    ),
    (
        "a resource the write may release",
        "class Conn\n    var id int\n    fn drop(self)\n        println(f\"closed {self.id}\")\n\nclass Pool\n    var conn Conn\n\nfn read(a out Pool, b Conn)\n    a.conn = Conn(id: b.id + 1)\n\nfn main()\n    var pool = Pool(conn: Conn(id: 1))\n    read({a}out pool, {b}pool.conn)\n    println(f\"{pool.conn.id}\")\n",
        "MER_TYP_066",
    ),
    (
        "a 'let'",
        "fn bump(a out int)\n    a += 1\n\nfn main()\n    let k = 1\n    bump({a}out k)\n    println(f\"{k}\")\n",
        "MER_TYP_042",
    ),
    (
        "a constant",
        "const K = 1\n\nfn bump(a out int)\n    a += 1\n\nfn main()\n    bump({a}out K)\n",
        "MER_TYP_042",
    ),
    (
        "a lent parameter",
        "fn bump(a out int)\n    a += 1\n\nfn twice(k int)\n    bump({a}out k)\n\nfn main()\n    twice(1)\n",
        "MER_TYP_042",
    ),
    (
        "a value no variable holds",
        "fn bump(a out int)\n    a += 1\n\nfn main()\n    bump({a}out 5)\n",
        "MER_TYP_054",
    ),
    (
        "another type",
        "fn bump(a out int)\n    a += 1\n\nfn main()\n    var x = 1.5\n    bump({a}out x)\n    println(f\"{x}\")\n",
        "MER_TYP_002",
    ),
    (
        "an atomic element",
        "use system.collections.array\nuse system.gpu.atomic\n\nfn bump(a out i32)\n    a += 1\n\nfn main()\n    gpu var hits = Array<Atomic<i32>, 4>()\n    gpu forall i in 0..4\n        bump({a}out hits[i])\n",
        "MER_TYP_054",
    ),
    (
        "an element another thread writes",
        "fn bump(a out int)\n    a += 1\n\nfn main()\n    gpu var out = [0, 1, 2, 3]\n    gpu forall i in 0..4\n        bump({a}out out[0])\n",
        "MER_TAR_005",
    ),
    (
        "a map's entry",
        "fn bump(a out int)\n    a += 1\n\nfn main()\n    var ks = {\"a\": 1}\n    bump({a}out ks[\"a\"])\n",
        "MER_TYP_054",
    ),
    (
        "a matched value a resource was read out of",
        "class Conn\n    var id int\n    fn drop(self)\n        println(f\"closed {self.id}\")\n\nenum Slot\n    Held(Conn)\n    Free\n\nfn clear(a out Slot)\n    a = Slot.Free\n\nfn main()\n    var s = Slot.Held(Conn(id: 1))\n    match s\n        Slot.Held(c)\n            clear({a}out s)\n            println(f\"{c.id}\")\n        Slot.Free: println(\"free\")\n",
        "MER_OWN_011",
    ),
    (
        "a collection its loop writes",
        "use system.collections.list\n\nfn grow(a out List<int>)\n    a.push(1)\n\nfn main()\n    var xs = List([1])\n    for x in xs\n        x += 1\n        grow({a}out xs)\n    println(f\"{xs.length()}\")\n",
        "MER_TYP_100",
    ),
    (
        "a captured value",
        "fn bump(a out int)\n    a += 1\n\nfn run(f fn())\n    f()\n\nfn main()\n    var k = 1\n    run(fn(): bump({a}out k))\n    println(f\"{k}\")\n",
        "MER_TYP_090",
    ),
    (
        "a buffer handed whole in device code",
        "use system.collections.array\n\nfn fill(a out Array<int, 4>)\n    a[0] = 1\n\nfn main()\n    gpu var dst = Array<int, 4>()\n    gpu forall i in 0..4\n        fill({a}out dst)\n",
        "MER_TAR_008",
    ),
];

#[test]
fn every_rule_on_an_out_argument_holds_for_a_named_one() {
    for (rule, source, code) in RULED_CALLS {
        let positional = source.replace("{a}", "").replace("{b}", "");
        let named = source.replace("{a}", "a: ").replace("{b}", "b: ");
        let turned = |source: &str| {
            let errors = match Pipeline::new().frontend(source) {
                Err(CompilerError::TypeErrors { errors, .. }) => errors,
                other => panic!("{rule}: expected a refusal, got {other:?}\n{source}"),
            };
            let words = errors.iter().map(|error| {
                let properties = error.kind.properties();
                format!(
                    "{} {:?} {:?}",
                    properties.code.as_str(),
                    properties.message,
                    properties.help
                )
            });
            words.collect::<Vec<_>>()
        };
        let refused = turned(&positional);
        assert!(refused[0].starts_with(code), "{rule}: {refused:?}");
        // A refusal quoting the call quotes the names it writes.
        let unnamed: Vec<_> = (turned(&named).iter())
            .map(|refusal| refusal.replace("(a: out ", "(out "))
            .collect();
        assert_eq!(unnamed, refused, "{rule}");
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
