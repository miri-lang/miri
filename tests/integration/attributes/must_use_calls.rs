// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! `@must_use` on a function or a method: a call whose result nobody reads
//! is warned about, naming the function, and the program still runs.

use super::utils::*;

const IGNORED: &str = "MER_TYP_104";

/// Checks `code` and returns what the checker said, asserting it accepted it.
fn checked(code: &str) -> String {
    let result = crate::utils::miri_check(code);
    let output = result.output();
    assert!(result.success, "the program must still compile:\n{output}");
    output
}

/// The number of times `needle` occurs in `haystack`.
fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

const PUT: &str = "
@must_use
fn put(x int) bool: x > 0
";

#[test]
fn test_a_call_standing_as_a_statement_is_warned_about_by_name() {
    let output = checked(&format!("{PUT}\nfn main()\n    put(3)\n"));
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(output.contains("`put`"), "names the function:\n{output}");
    assert!(
        output.contains("read the result"),
        "offers the repair:\n{output}"
    );
}

#[test]
fn test_a_warned_call_still_runs() {
    assert_runs_with_output(
        &format!("{PUT}\nfn main()\n    put(3)\n    println(\"done\")\n"),
        "done",
    );
}

#[test]
fn test_a_result_that_is_read_is_not_warned_about() {
    let output = checked(&format!(
        "{PUT}
fn forwarded() bool
    return put(1)

fn tail() bool
    put(2)

fn main()
    if put(3)
        println(\"put\")
    let ok = put(4)
    let _ = put(5)
    println(f\"{{ok}} {{forwarded()}} {{tail()}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

#[test]
fn test_a_tail_call_ending_a_branch_the_function_returns_is_not_warned_about() {
    let output = checked(&format!(
        "{PUT}
fn pick(flag bool) bool
    if flag
        put(1)
    else
        put(2)

fn main()
    println(f\"{{pick(true)}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

#[test]
fn test_a_call_ending_a_branch_nobody_reads_is_warned_about() {
    let output = checked(&format!(
        "{PUT}
fn main()
    let n = 2
    if n > 1
        put(1)
    match n
        1: put(2)
        _: println(\"other\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 2, "{output}");
}

#[test]
fn test_a_lambda_returning_nothing_that_ends_on_the_call_is_warned_about() {
    let output = checked(&format!(
        "{PUT}
fn run(f fn())
    f()

fn main()
    run(fn(): put(3))
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
}

const STORE: &str = "
class Store
    var value int

    @must_use
    fn set(v int) bool
        if v < 0
            return false
        self.value = v
        return true

    @must_use
    fn holds<T>(v T) bool
        return true

    @must_use
    static fn fresh() Store
        return Store(value: 0)
";

#[test]
fn test_a_method_call_standing_as_a_statement_is_warned_about() {
    let output = checked(&format!(
        "{STORE}
fn main()
    var s = Store(value: 1)
    s.set(2)
    if s.set(3)
        println(f\"{{s.value}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(
        output.contains("`Store.set`"),
        "names the method:\n{output}"
    );
}

#[test]
fn test_a_generic_method_call_standing_as_a_statement_is_warned_about() {
    let output = checked(&format!(
        "{STORE}
fn main()
    let s = Store(value: 1)
    s.holds(\"text\")
    let ok = s.holds(4)
    println(f\"{{ok}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(output.contains("`Store.holds`"), "{output}");
}

#[test]
fn test_a_static_method_call_standing_as_a_statement_is_warned_about() {
    let output = checked(&format!(
        "{STORE}
fn main()
    Store.fresh()
    let s = Store.fresh()
    println(f\"{{s.value}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(output.contains("`Store.fresh`"), "{output}");
}

const SLOTS: &str = "
class Slots
    var used int

    @must_use
    fn claim() bool
        self.used += 1
        return true

class Ledger extends Slots
    var name String

class Strict extends Slots
    fn claim() bool
        return false
";

#[test]
fn test_an_inherited_method_carries_the_mark() {
    let output = checked(&format!(
        "{SLOTS}
fn main()
    var l = Ledger(used: 0, name: \"a\")
    l.claim()
    println(f\"{{l.used}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(output.contains("`Ledger.claim`"), "{output}");
}

#[test]
fn test_an_override_carries_the_mark_of_the_method_it_overrides() {
    let output = checked(&format!(
        "{SLOTS}
fn main()
    var s = Strict(used: 0)
    s.claim()
    var base Slots = Strict(used: 0)
    base.claim()
    println(f\"{{s.used}} {{base.used}}\")
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 2, "{output}");
    assert!(output.contains("`Strict.claim`"), "{output}");
    assert!(output.contains("`Slots.claim`"), "{output}");
}

#[test]
fn test_a_trait_method_carries_the_mark_to_every_call_reaching_it() {
    let output = checked(
        "
trait Writer
    @must_use
    fn write(text String) bool

class Console implements Writer
    fn write(text String) bool
        println(text)
        return true

fn through<W implements Writer>(w W)
    w.write(\"generic\")

fn main()
    let c = Console()
    c.write(\"class\")
    let w Writer = Console()
    w.write(\"trait\")
    through(c)
",
    );
    assert_eq!(occurrences(&output, IGNORED), 3, "{output}");
}

#[test]
fn test_a_discarded_value_of_a_must_use_type_is_refused_once_with_no_warning_beside_it() {
    let result = crate::utils::miri_check(
        "
use system.result

@must_use
fn divide(a int, b int) Result<int, String>
    if b == 0
        return Result.Err(\"division by zero\")
    return Result.Ok(a / b)

fn main()
    divide(10, 2)
",
    );
    let output = result.output();
    assert!(
        !result.success,
        "the discarded Result is refused:\n{output}"
    );
    assert_eq!(occurrences(&output, "MER_OWN_004"), 1, "{output}");
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

#[test]
fn test_a_function_without_the_mark_is_not_warned_about() {
    let output = checked(
        "
fn put(x int) bool: x > 0

fn main()
    put(3)
",
    );
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

#[test]
fn test_a_local_function_shadowing_a_marked_one_is_not_warned_about() {
    let output = checked(&format!(
        "{PUT}
fn main()
    fn put(x int) bool
        return x < 0
    put(3)
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

#[test]
fn test_a_marked_function_of_another_module_is_found_through_its_declaration() {
    let output = check_project(&[
        (
            "main.mi",
            "use local.lib.{put}\n\nfn main()\n    put(3)\n    let ok = put(4)\n    println(f\"{ok}\")\n",
        ),
        ("lib.mi", "@must_use\npublic fn put(x int) bool: x > 0\n"),
    ]);
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(output.contains("`put`"), "{output}");
}

const NO_RESULT: &str = "it returns no result to read";

#[test]
fn test_the_mark_on_a_function_with_no_return_type_is_refused() {
    assert_compiler_error(
        "
@must_use
fn log(text String)
    println(text)

fn main()
    log(\"hello\")
",
        &format!("Attribute @must_use is not valid on 'log': {NO_RESULT}"),
    );
}

#[test]
fn test_the_mark_on_a_method_with_no_return_type_is_refused() {
    let result = crate::utils::miri_check(
        "
class Counter
    var count int

    @must_use
    fn bump()
        self.count += 1

fn main()
    var c = Counter(count: 0)
    c.bump()
",
    );
    let output = result.output();
    assert!(!result.success, "{output}");
    assert!(output.contains("MER_TYP_013"), "{output}");
    assert!(output.contains(&format!("'bump': {NO_RESULT}")), "{output}");
    assert!(
        output.contains("remove the mark or declare a return type"),
        "offers the repair:\n{output}"
    );
}

#[test]
fn test_the_mark_on_a_trait_method_with_no_return_type_is_refused() {
    assert_compiler_error(
        "
trait Logger
    @must_use
    fn log(text String)

fn main()
    println(\"x\")
",
        &format!("Attribute @must_use is not valid on 'log': {NO_RESULT}"),
    );
}

#[test]
fn test_a_marked_local_function_leaves_a_top_level_one_of_its_name_unmarked() {
    let output = checked(
        "
fn put(x int) bool: x > 0

fn helper() bool
    @must_use
    fn put(x int) bool
        return x < 0
    return put(3)

fn main()
    put(3)
    println(f'{helper()}')
",
    );
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

/// A binding holding a function value takes no mark from the function its
/// name shadows.
#[test]
fn test_a_call_through_a_binding_shadowing_a_marked_function_is_not_warned_about() {
    let output = checked(&format!(
        "{PUT}
fn run(put fn(x int) bool)
    put(3)

fn main()
    run(fn(x int) bool: x > 1)
    let put = fn(x int) bool: x > 2
    put(4)
"
    ));
    assert_eq!(occurrences(&output, IGNORED), 0, "{output}");
}

/// A function a body declares carries its own mark, as a top-level one does.
#[test]
fn test_a_call_of_a_marked_local_function_is_warned_about() {
    let output = checked(
        "
fn main()
    @must_use
    fn put(x int) bool
        return x < 0
    put(3)
    let ok = put(4)
    println(f'{ok}')
",
    );
    assert_eq!(occurrences(&output, IGNORED), 1, "{output}");
    assert!(output.contains("`put`"), "{output}");
}
