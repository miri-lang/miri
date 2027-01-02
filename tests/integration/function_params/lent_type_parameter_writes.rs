// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A method called on a lent value of a type parameter writes at some of the
//! types its function is compiled for and only reads at others, so the call
//! that names the type is the one refused (MER_TYP_042). Declared `out`, the
//! parameter is the caller's value at every type, and each call says so.

use super::utils::*;

const CODE: &str = "MER_TYP_042";

/// `Stone.step` reads its receiver and `Robot.step` writes it.
const AGENTS: &str = r#"
trait Agent
    fn step() int

class Stone implements Agent
    public var at int
    fn step() int: self.at

class Robot implements Agent
    public var at int
    fn step() int
        self.at = self.at + 1
        return self.at

class Box<T extends Agent>
    public var item T
    fn init(item T)
        self.item = item
    fn poke() int: self.item.step()
"#;

const LENT: &str =
    "a parameter its caller lends: only a parameter declared 'out' is written for the caller";

/// `program` after the agents, with the list module where it builds one.
fn with_agents(program: &str) -> String {
    let import = if program.contains("List(") {
        "use system.collections.list\n"
    } else {
        ""
    };
    format!("{import}{AGENTS}{program}")
}

/// Asserts `program`, over the agents, is refused once, at the line marked
/// `WRITE`, with `message` followed by what every such refusal says, and a
/// help naming each of `help`.
fn assert_refused(program: &str, message: &str, help: &[&str]) {
    let code = with_agents(program);
    let diagnostic = assert_only_refusal(CODE, &code, "WRITE", &format!("{message}, {LENT}"));
    let found = diagnostic.help.unwrap_or_default();
    for part in help {
        assert!(found.contains(part), "the help says {part:?}: {found}");
    }
}

fn assert_accepted(program: &str, output: &str) {
    assert_runs_with_output(&with_agents(program), output);
}

const GO: &str = "
fn go<T extends Agent>(a T) int: a.step()
";

#[test]
fn each_type_a_function_is_compiled_for_is_judged_on_its_own() {
    assert_accepted(
        &format!("{GO}\nfn main()\n    println(f\"{{go(Stone(4))}}\")\n"),
        "4",
    );
    assert_refused(
        &format!(
            "{GO}
fn main()
    var r = Robot(4)
    println(f\"{{go(Stone(4))}}\")
    println(f\"{{go(r)}}\") // WRITE
"
        ),
        "'go<Robot>' calls 'Robot.step', which writes 'a'",
        &[
            "declare the parameter 'a' of 'go' 'out' ('a out T') to write the caller's value",
            "or use 'go' at a type whose 'step' only reads",
        ],
    );
}

#[test]
fn the_help_offers_no_copy_of_a_value_of_a_type_parameter() {
    let code = format!("{AGENTS}{GO}\nfn main()\n    println(f\"{{go(Robot(4))}}\") // WRITE\n");
    let diagnostic = assert_refused_at(&code, CODE, "WRITE");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some("declare the parameter 'a' of 'go' 'out' ('a out T') to write the caller's value, or use 'go' at a type whose 'step' only reads")
    );
}

#[test]
fn an_out_parameter_of_a_type_parameter_writes_the_callers_value() {
    assert_accepted(
        r#"
fn go<T extends Agent>(a out T) int: a.step()

fn all<T extends Agent>(xs out [T])
    for x in xs
        x.step()

fn main()
    var s = Stone(4)
    var r = Robot(4)
    println(f"{go(out s)} {go(out r)} {r.at}")
    var rs = List([Robot(1), Robot(5)])
    all(out rs)
    println(f"{rs[0].at} {rs[1].at}")
"#,
        "4 5 5\n2 6",
    );
}

#[test]
fn a_function_handing_its_parameter_on_is_judged_at_the_outermost_call() {
    let chain = r#"
fn inner<T extends Agent>(a T) int: a.step()
fn middle<U extends Agent>(b U) int: inner(b)
fn outer<V extends Agent>(c V) int: middle(c)
"#;
    assert_accepted(
        &format!("{chain}\nfn main()\n    println(f\"{{outer(Stone(3))}}\")\n"),
        "3",
    );
    assert_refused(
        &format!("{chain}\nfn main()\n    println(f\"{{outer(Robot(3))}}\") // WRITE\n"),
        "'outer<Robot>' reaches 'inner', whose call of 'Robot.step' writes 'a'",
        &["declare the parameter 'a' of 'inner' 'out' ('a out T')"],
    );
}

#[test]
fn a_place_in_a_parameter_is_judged_as_the_parameter_is() {
    for (body, place) in [
        ("fn go<T extends Agent>(a [T]) int: a[0].step()", "a[0]"),
        (
            "fn go<T extends Agent>(a [T]) int\n    for x in a\n        return x.step()\n    return 0",
            "x",
        ),
    ] {
        assert_accepted(
            &format!("{body}\n\nfn main()\n    println(f\"{{go(List([Stone(3)]))}}\")\n"),
            "3",
        );
        assert_refused(
            &format!("{body}\n\nfn main()\n    println(f\"{{go(List([Robot(3)]))}}\") // WRITE\n"),
            &format!("'go<Robot>' calls 'Robot.step', which writes '{place}', a place in 'a'"),
            &["'a out [T]'"],
        );
    }
    let held = "fn go<T extends Agent>(a Box<T>) int: a.item.step()";
    assert_accepted(
        &format!("{held}\n\nfn main()\n    println(f\"{{go(Box<Stone>(Stone(3)))}}\")\n"),
        "3",
    );
    assert_refused(
        &format!("{held}\n\nfn main()\n    println(f\"{{go(Box<Robot>(Robot(3)))}}\") // WRITE\n"),
        "'go<Robot>' calls 'Robot.step', which writes 'a.item', a place in 'a'",
        &["'a out Box<T>'"],
    );
}

#[test]
fn a_generic_class_writes_its_receiver_where_the_type_it_holds_does() {
    assert_accepted(
        r#"
fn look(b Box<Stone>) int: b.poke()

fn main()
    println(f"{look(Box<Stone>(Stone(2)))}")
    let b = Box<Robot>(Robot(1))
    println(f"{b.poke()} {b.item.at}")
"#,
        "2\n2 2",
    );
    assert_refused(
        r#"
fn look(b Box<Robot>) int: b.poke() // WRITE

fn main()
    println(f"{look(Box<Robot>(Robot(2)))}")
"#,
        "'poke' writes 'b' through 'Robot.step'",
        &["'b out Box<Robot>'"],
    );
    let open = "fn look<T extends Agent>(b Box<T>) int: b.poke()";
    assert_accepted(
        &format!("{open}\n\nfn main()\n    println(f\"{{look(Box<Stone>(Stone(2)))}}\")\n"),
        "2",
    );
    assert_refused(
        &format!(
            "{open}\n\nfn main()\n    println(f\"{{look(Box<Robot>(Robot(2)))}}\") // WRITE\n"
        ),
        "'look<Robot>' calls 'poke', which writes 'b' through 'Robot.step'",
        &["'b out Box<T>'"],
    );
}

#[test]
fn a_class_extending_an_instance_writes_as_that_instance_does() {
    let boxes = r#"
class RobotBox extends Box<Robot>
    fn init()
        super.init(Robot(5))

class StoneBox extends Box<Stone>
    fn init()
        super.init(Stone(5))
"#;
    assert_accepted(
        &format!("{boxes}\nfn look(b StoneBox) int: b.poke()\n\nfn main()\n    println(f\"{{look(StoneBox())}}\")\n"),
        "5",
    );
    assert_refused(
        &format!("{boxes}\nfn look(b RobotBox) int: b.poke() // WRITE\n\nfn main()\n    println(f\"{{look(RobotBox())}}\")\n"),
        "'poke' writes 'b' through 'Robot.step'",
        &["'b out RobotBox'"],
    );
}

/// A class extending a generic one is held at it, and the type it is held at
/// says what the inherited method's parameter stands for.
#[test]
fn a_subclass_does_not_make_every_instance_of_its_base_a_writing_one() {
    let boxes = r#"
class Crate<V extends Agent> extends Box<V>
    fn init(item V)
        super.init(item)

fn look(b Box<Stone>) int: b.poke()

fn relay<S extends Agent>(b Box<S>) int: b.poke()
"#;
    assert_accepted(
        &format!(
            "{boxes}
fn main()
    println(f\"{{look(Crate<Stone>(Stone(2)))}} {{relay(Box<Stone>(Stone(3)))}}\")
"
        ),
        "2 3",
    );
    assert_refused(
        &format!(
            "{boxes}
fn main()
    println(f\"{{relay(Box<Robot>(Robot(3)))}}\") // WRITE
"
        ),
        "'relay<Robot>' calls 'poke', which writes 'b' through 'Robot.step'",
        &["'b out Box<S>'"],
    );
}

#[test]
fn a_method_of_a_generic_class_and_a_generic_method_are_judged_where_they_are_called() {
    let tools = r#"
class Tool
    public var n int
    fn go<T extends Agent>(a T) int: a.step()

class Runner<T extends Agent>
    public var n int
    fn go(a T) int: a.step()
"#;
    assert_accepted(
        &format!(
            "{tools}
fn main()
    println(f\"{{Tool(1).go(Stone(6))}} {{Runner<Stone>(1).go(Stone(7))}}\")
"
        ),
        "6 7",
    );
    assert_refused(
        &format!("{tools}\nfn main()\n    println(f\"{{Tool(1).go(Robot(6))}}\") // WRITE\n"),
        "'Tool.go<Robot>' calls 'Robot.step', which writes 'a'",
        &["declare the parameter 'a' of 'go' 'out' ('a out T')"],
    );
    assert_refused(
        &format!(
            "{tools}
fn main()
    let runner = Runner<Robot>(1)
    println(f\"{{runner.go(Robot(6))}}\") // WRITE
"
        ),
        "'Runner<Robot>.go' calls 'Robot.step', which writes 'a'",
        &["declare the parameter 'a' of 'go' 'out' ('a out T')"],
    );
}

#[test]
fn a_method_an_override_replaces_is_not_judged_for_the_overriding_class() {
    assert_accepted(
        r#"
class Runner<T extends Agent>
    fn go(a T) int: a.step()

class Still extends Runner<Robot>
    fn go(a Robot) int: a.at

fn main()
    println(f"{Still().go(Robot(3))}")
"#,
        "3",
    );
}

#[test]
fn a_trait_default_writes_where_the_class_running_it_does() {
    let walkers = r#"
trait Walker extends Agent
    fn twice() int: self.step() + self.step()

class Leg implements Walker
    public var at int
    fn step() int
        self.at += 1
        return self.at

class Wall implements Walker
    public var at int
    fn step() int: self.at

fn go<T extends Walker>(a T) int: a.twice()
"#;
    assert_accepted(
        &format!("{walkers}\nfn main()\n    println(f\"{{go(Wall(2))}}\")\n"),
        "4",
    );
    assert_refused(
        &format!("{walkers}\nfn main()\n    println(f\"{{go(Leg(2))}}\") // WRITE\n"),
        "'go<Leg>' calls 'Leg.twice', which writes 'a'",
        &["use 'go' at a type whose 'twice' only reads"],
    );
}

#[test]
fn a_parameter_bound_to_a_trait_is_judged_by_every_type_implementing_it() {
    assert_refused(
        &format!(
            "{GO}
fn main()
    let a Agent = Stone(1)
    println(f\"{{go(a)}}\") // WRITE
"
        ),
        "'go<Agent>' calls 'step', which writes 'a' in a type implementing or extending 'Agent'",
        &["'a out T'"],
    );
}

#[test]
fn a_lambda_and_a_nested_function_over_the_parameter_are_judged_with_their_function() {
    for body in [
        "fn go<T extends Agent>(a T) int\n    let f = fn(x T) int: x.step()\n    return f(a)",
        "fn go<T extends Agent>(a T) int\n    fn inner(x T) int\n        return x.step()\n    return inner(a)",
    ] {
        assert_accepted(
            &format!("{body}\n\nfn main()\n    println(f\"{{go(Stone(3))}}\")\n"),
            "3",
        );
        assert_refused(
            &format!("{body}\n\nfn main()\n    println(f\"{{go(Robot(3))}}\") // WRITE\n"),
            "'go<Robot>' calls 'Robot.step', which writes 'x'",
            &["declare the parameter 'x' in 'go' 'out' ('x out T')"],
        );
    }
}

#[test]
fn a_resource_the_function_keeps_is_its_own_to_write_at_every_type() {
    assert_hook_check_output(
        &format!(
            "{AGENTS}
class Token implements Agent
    public var id int
    fn step() int
        self.id += 1
        return self.id
    fn drop(self)
        println(f\"drop {{self.id}}\")

fn stepped<T extends Agent>(t T) T
    let _n = t.step()
    return t

fn main()
    let k = stepped(Token(1))
    println(f\"{{k.id}}\")
"
        ),
        "2\ndrop 2",
    );
}

#[test]
fn a_payload_and_a_copy_are_the_functions_own_at_every_type() {
    assert_accepted(
        r#"
fn paid<T extends Agent>(a T?) int
    if let Some(x) = a: return x.step()
    return 0

fn copied<T extends Agent>(a T) int
    var own = a
    return own.step()

fn main()
    println(f"{paid(Some(Robot(1)))} {copied(Robot(4))}")
"#,
        "2 5",
    );
}

#[test]
fn a_map_value_and_a_tuple_position_are_places_in_the_parameter() {
    let held = r#"
fn mapped<T extends Agent>(a {String: T}) int
    var n = 0
    for _k, v in a
        n += v.step()
    return n

fn paired<T extends Agent>(a (T, int)) int: a.0.step()
"#;
    assert_accepted(
        &format!(
            "{held}
fn main()
    let stones = {{\"a\": Stone(1)}}
    println(f\"{{mapped(stones)}} {{paired((Stone(2), 2))}}\")
"
        ),
        "1 2",
    );
    assert_refused(
        &format!(
            "{held}
fn main()
    let robots = {{\"a\": Robot(1)}}
    println(f\"{{mapped(robots)}}\") // WRITE
"
        ),
        "'mapped<Robot>' calls 'Robot.step', which writes 'v', a place in 'a'",
        &["'a out {String: T}'"],
    );
    assert_refused(
        &format!("{held}\nfn main()\n    println(f\"{{paired((Robot(1), 2))}}\") // WRITE\n"),
        "'paired<Robot>' calls 'Robot.step', which writes 'a.0', a place in 'a'",
        &["'a out (T, int)'"],
    );
}

#[test]
fn a_constructor_is_judged_for_the_instance_it_builds() {
    let keep = r#"
class Keep<T extends Agent>
    public var n int
    fn init(a T)
        self.n = a.step()
"#;
    assert_accepted(
        &format!("{keep}\nfn main()\n    println(f\"{{Keep<Stone>(Stone(3)).n}}\")\n"),
        "3",
    );
    assert_refused(
        &format!("{keep}\nfn main()\n    println(f\"{{Keep<Robot>(Robot(3)).n}}\") // WRITE\n"),
        "'Keep<Robot>.init' calls 'Robot.step', which writes 'a'",
        &["use 'Keep' at a type whose 'step' only reads"],
    );
}

#[test]
fn an_instance_of_a_generic_class_is_judged_through_every_level_it_holds() {
    let shells = format!(
        "{GO}
class Shell<T extends Agent> implements Agent
    public var item T
    fn init(item T)
        self.item = item
    fn step() int: self.item.step()

fn wrapped<U extends Agent>(a U) int: go(Shell<U>(a))
"
    );
    assert_accepted(
        &format!(
            "{shells}
fn main()
    println(f\"{{go(Shell<Shell<Stone>>(Shell<Stone>(Stone(1))))}} {{wrapped(Stone(2))}}\")
"
        ),
        "1 2",
    );
    assert_refused(
        &format!(
            "{shells}
fn main()
    println(f\"{{go(Shell<Shell<Robot>>(Shell<Robot>(Robot(1))))}}\") // WRITE
"
        ),
        "'go<Shell<Shell<Robot>>>' calls 'step', which writes 'a' through 'Robot.step'",
        &["'a out T'"],
    );
    assert_refused(
        &format!("{shells}\nfn main()\n    println(f\"{{wrapped(Robot(1))}}\") // WRITE\n"),
        "'wrapped<Robot>' reaches 'go', whose call of 'step' writes 'a' through 'Robot.step'",
        &["declare the parameter 'a' of 'go' 'out' ('a out T')"],
    );
}

const SAME: &str = r#"
trait Same
    fn bump() int
    fn both(o Self) int: self.bump() + o.bump()

class Still implements Same
    public var n int
    fn bump() int: self.n

class Counter implements Same
    public var n int
    fn bump() int
        self.n += 1
        return self.n
"#;

#[test]
fn a_trait_default_handed_a_value_of_its_class_is_judged_for_the_class() {
    assert_accepted(
        &format!(
            "{SAME}
fn main()
    println(f\"{{Still(1).both(Still(2))}} {{Counter(1).bump()}}\")
"
        ),
        "3 2",
    );
    assert_refused(
        &format!("{SAME}\nfn main()\n    println(f\"{{Counter(1).both(Counter(2))}}\") // WRITE\n"),
        "'Counter.both' calls 'Counter.bump', which writes 'o'",
        &["declare the parameter 'o' of 'both' 'out' ('o out Self')"],
    );
}

#[test]
fn a_function_of_another_module_is_judged_at_the_call_that_names_the_type() {
    let library = "public trait Agent\n    fn step() int\n\npublic fn go<T extends Agent>(a T) int: a.step()\n";
    let program = |body: &str| {
        format!(
            "use local.lib

class Mover implements Agent
    public var at int
    fn step() int
        {body}

fn main()
    println(f\"{{go(Mover(3))}}\")
"
        )
    };
    let reads = program("return self.at");
    assert_project_runs_with_output(&[("main.mi", &reads), ("lib.mi", library)], "3");
    let writes = program("self.at += 1\n        return self.at");
    for expected in [
        "main.mi:10:16",
        "'go<Mover>' calls 'Mover.step', which writes 'a'",
    ] {
        assert_project_compiler_error(&[("main.mi", &writes), ("lib.mi", library)], expected);
    }
}

#[test]
fn a_method_called_only_through_a_trait_slot_judges_no_other() {
    assert_accepted(
        r#"
trait Same
    fn bump() int
    fn name() int
    fn both(o Self) int: self.bump() + o.bump()

class Counter implements Same
    public var n int
    fn bump() int
        self.n += 1
        return self.n
    fn name() int: self.n

fn named(s Same) int: s.name()

fn main()
    println(f"{named(Counter(7))}")
"#,
        "7",
    );
}

/// Asserts `program`, over the agents, is refused at the line marked `WRITE`
/// with a help naming the declaration `declared`, and no copy.
fn assert_out_argument_refused(program: &str, parameter: &str, declared: &str) {
    let diagnostic = assert_refused_at(&with_agents(program), CODE, "WRITE");
    assert!(
        diagnostic
            .message
            .contains(&format!("'{parameter}' is immutable")),
        "{diagnostic:#?}"
    );
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            format!(
                "declare the parameter 'out' ('{declared}') so the call writes its caller's value"
            )
            .as_str()
        ),
        "{program}"
    );
}

#[test]
fn a_function_value_declaring_out_is_not_handed_a_lent_parameter() {
    let handed = |parameter: &str| {
        format!(
            "
fn through<T extends Agent>({parameter}, f fn(x out T) int) int: f(out a) // WRITE
"
        )
    };
    let built = |parameter: &str| {
        format!(
            "
fn through<T extends Agent>({parameter}) int
    let f = fn(x out T) int: x.step()
    return f(out a) // WRITE
"
        )
    };
    for (function, callback) in [
        (
            handed as fn(&str) -> String,
            ", fn(x out Robot) int: x.step()",
        ),
        (built, ""),
    ] {
        assert_out_argument_refused(
            &format!(
                "{}\nfn main()\n    println(f\"{{through(Robot(4){callback})}}\")\n",
                function("a T")
            ),
            "a",
            "a out T",
        );
        assert_accepted(
            &format!(
                "{}
fn main()
    var r = Robot(4)
    println(f\"{{through(out r{callback})}} {{r.at}}\")
",
                function("a out T")
            ),
            "5 5",
        );
    }
}

#[test]
fn an_exchange_writes_only_parameters_declared_out() {
    let trade = |parameters: &str, call: &str| {
        format!(
            "
fn trade<T>({parameters})
    swap(out a, out b) // WRITE

fn main()
    var x = Robot(1)
    var y = Robot(2)
    trade({call})
    println(f\"{{x.at}} {{y.at}}\")
"
        )
    };
    let with_swap = |program: String| format!("use system.memory\n{}", with_agents(&program));
    for (parameters, call, name) in [
        ("a T, b T", "x, y", "a"),
        ("a T, b out T", "x, out y", "a"),
        ("a out T, b T", "out x, y", "b"),
    ] {
        let code = with_swap(trade(parameters, call));
        let diagnostic = assert_refused_at(&code, CODE, "WRITE");
        let help = format!(
            "declare the parameter 'out' ('{name} out T') so the call writes its caller's value"
        );
        assert_eq!(diagnostic.help.as_deref(), Some(help.as_str()), "{code}");
    }
    assert_runs_with_output(&with_swap(trade("a out T, b out T", "out x, out y")), "2 1");
}
