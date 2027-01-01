// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use miri::ast::statement::StatementKind;
use miri::error::diagnostic::Diagnostic;
use miri::error::{CompilerError, Span, TypeError};
use miri::pipeline::{program_uses_gpu, BuildOptions, CodegenMode, Listing, Pipeline};

fn detects_gpu(source: &str) -> bool {
    let pipeline = Pipeline::new();
    let result = pipeline.frontend_script(source).expect("frontend");
    program_uses_gpu(result.ast.body.iter())
}

#[test]
fn program_uses_gpu_finds_gpu_for_at_top_level() {
    assert!(detects_gpu(
        "
use system.gpu
use system.collections.array

gpu var dst = [0, 0, 0, 0]
gpu forall i in 0..4
    dst[i] = i
"
    ));
}

#[test]
fn program_uses_gpu_walks_into_class_body() {
    assert!(detects_gpu(
        "
use system.gpu

class Worker
    gpu fn kernel()
        let x = 1
"
    ));
}

#[test]
fn program_uses_gpu_false_for_cpu_only_program() {
    assert!(!detects_gpu(
        "
use system.io
fn main()
    println(\"hello\")
"
    ));
}

/// Runs the script frontend on a program expected to fail type checking and
/// returns the errors and the warnings reported alongside them.
fn expect_type_errors(source: &str) -> (Vec<TypeError>, Vec<Diagnostic>) {
    match Pipeline::new().frontend_script(source) {
        Err(CompilerError::TypeErrors { errors, warnings }) => (errors, warnings),
        Err(other) => panic!("expected type errors, got {other:?}"),
        Ok(_) => panic!("expected the program to be rejected, but it type-checked"),
    }
}

/// The source text a span selects, as the diagnostic renderer would slice it.
fn spanned_text(source: &str, span: Span) -> &str {
    &source[span.start..span.end]
}

/// The rendered message of each type error, in report order.
fn error_messages(errors: &[TypeError]) -> Vec<String> {
    errors
        .iter()
        .map(|e| e.kind.properties().message.unwrap_or_default())
        .collect()
}

#[test]
fn frontend_reports_a_parser_error_for_an_unclosed_string() {
    let error = Pipeline::new()
        .frontend("fn main()\n    let s = \"unterminated\n")
        .expect_err("unterminated string literal must be rejected");

    match error {
        CompilerError::Parser(syntax) => {
            assert_eq!(syntax.count(), 1, "one declaration, one fault");
            // The span runs from the opening quote to the end of the line: an
            // unterminated literal is only recognised once the line ends, so
            // the newline that ended it is part of the reported text.
            assert_eq!(
                spanned_text(
                    "fn main()\n    let s = \"unterminated\n",
                    syntax.first().span
                ),
                "\"unterminated\n"
            );
        }
        other => panic!("expected a parser error, got {other:?}"),
    }
}

#[test]
fn frontend_reports_every_type_error_from_one_pass() {
    let source = "\
fn main()
    let a = 10
    let b = aa
    let c = bb
";
    let (errors, _) = expect_type_errors(source);

    assert_eq!(
        error_messages(&errors),
        vec!["Undefined variable: aa", "Undefined variable: bb"],
        "both undefined variables must be reported, in source order"
    );
    let spans: Vec<&str> = errors
        .iter()
        .map(|e| spanned_text(source, e.span))
        .collect();
    assert_eq!(spans, vec!["aa", "bb"]);
}

#[test]
fn type_errors_carry_the_warnings_reported_before_them() {
    let source = "\
fn main()
    var x = 5
    let y = --x
    let z = missing
";
    let (errors, warnings) = expect_type_errors(source);

    assert_eq!(errors.len(), 1, "one undefined variable");
    let codes: Vec<&str> = warnings.iter().filter_map(|w| w.code).collect();
    assert_eq!(
        codes,
        vec!["MER_TYP_024"],
        "the decrement warning must survive the failing check, not be dropped with it"
    );
    assert_eq!(
        spanned_text(source, warnings[0].span.expect("warning span")),
        "--x"
    );
}

#[test]
fn a_successful_check_exposes_its_warnings_on_the_type_checker() {
    let source = "\
fn main()
    var x = 5
    let y = --x
    return y
";
    let result = Pipeline::new()
        .frontend_script(source)
        .expect("program with only warnings must type-check");

    let codes: Vec<&str> = result
        .type_checker
        .warnings()
        .iter()
        .filter_map(|w| w.code)
        .collect();
    assert_eq!(codes, vec!["MER_TYP_024"]);
}

#[test]
fn a_type_error_span_selects_exactly_the_offending_text() {
    let source = "\
fn main()
    let total = 1
    let n = totl
";
    let (errors, _) = expect_type_errors(source);

    assert_eq!(spanned_text(source, errors[0].span), "totl");
}

#[test]
fn a_type_error_span_is_exact_on_a_final_line_without_a_newline() {
    let source = "fn main()\n    let n = missing";
    let (errors, _) = expect_type_errors(source);

    let span = errors[0].span;
    assert_eq!(spanned_text(source, span), "missing");
    assert_eq!(
        span.end,
        source.len(),
        "a span ending at EOF must stay inside the source"
    );
}

#[test]
fn a_type_error_span_counts_bytes_past_multi_byte_text() {
    let source = "\
fn main()
    let greeting = \"héllo wörld\"
    let n = missing
";
    let (errors, _) = expect_type_errors(source);

    assert_eq!(
        spanned_text(source, errors[0].span),
        "missing",
        "spans are byte offsets: a char-offset span would slice into the wrong text"
    );
}

#[test]
fn a_type_error_span_counts_bytes_past_a_multi_byte_comment() {
    let source = "\
// naïve — résumé
fn main()
    let n = missing
";
    let (errors, _) = expect_type_errors(source);

    assert_eq!(spanned_text(source, errors[0].span), "missing");
}

/// Names of the top-level function declarations in a frontend result.
fn top_level_functions(program: &miri::ast::Program) -> Vec<&str> {
    program
        .body
        .iter()
        .filter_map(|stmt| {
            let StatementKind::FunctionDeclaration(decl) = &stmt.node else {
                return None;
            };
            Some(decl.name.as_str())
        })
        .collect()
}

#[test]
fn the_plain_frontend_leaves_a_bare_script_unwrapped() {
    let result = Pipeline::new()
        .frontend("let x = 1\n")
        .expect("a bare script type-checks");

    assert!(
        top_level_functions(&result.ast).is_empty(),
        "frontend must not synthesize a main; only frontend_script wraps"
    );
}

#[test]
fn the_script_frontend_wraps_bare_statements_in_main() {
    let result = Pipeline::new()
        .frontend_script("let x = 1\n")
        .expect("a bare script type-checks");

    assert_eq!(top_level_functions(&result.ast), vec!["main"]);
}

#[test]
fn the_script_frontend_wraps_empty_source_in_main() {
    let result = Pipeline::new()
        .frontend_script("")
        .expect("empty source type-checks");

    assert_eq!(top_level_functions(&result.ast), vec!["main"]);
}

#[test]
fn the_script_frontend_does_not_wrap_a_program_that_has_main() {
    let result = Pipeline::new()
        .frontend_script("fn helper() int\n    return 1\n\nfn main()\n    let x = helper()\n")
        .expect("program with main type-checks");

    assert_eq!(top_level_functions(&result.ast), vec!["helper", "main"]);
}

#[test]
fn source_path_is_none_until_it_is_configured() {
    assert_eq!(Pipeline::new().source_path(), None);
    assert_eq!(
        Pipeline::new()
            .with_source_path("/tmp/program.mi".to_string())
            .source_path(),
        Some("/tmp/program.mi")
    );
}

#[test]
fn build_propagates_the_frontend_error_without_writing_an_artifact() {
    let out_dir = tempfile::tempdir().expect("temp dir");
    let out_path = out_dir.path().join("program");
    let opts = BuildOptions {
        out_path: Some(out_path.clone()),
        ..BuildOptions::default()
    };

    let error = Pipeline::new()
        .build("fn main()\n    let x = missing\n", &opts)
        .expect_err("a rejected program must not build");

    assert!(
        matches!(error, CompilerError::TypeErrors { .. }),
        "expected the frontend error to reach the caller, got {error:?}"
    );
    assert!(
        !out_path.exists(),
        "no artifact may be written for a rejected program"
    );
}

#[test]
fn get_mir_reports_the_type_error_instead_of_emitting_mir() {
    let error = Pipeline::new()
        .get_mir("fn main()\n    let x = missing\n")
        .expect_err("a rejected program has no MIR");

    assert!(
        matches!(error, CompilerError::TypeErrors { .. }),
        "expected a type error, got {error:?}"
    );
}

fn lowered_body_names(source: &str) -> Vec<String> {
    Pipeline::new()
        .get_gpu_mir_bodies(source)
        .expect("lowering")
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// A method of a generic class compiled at an instance was checked there, and
/// a method is checked at an instance only where the program uses it. So a
/// method nothing calls is not compiled for a scalar instance either: its body
/// may apply an operator the argument does not support.
#[test]
fn a_method_nothing_calls_is_not_compiled_for_a_scalar_instance() {
    let names = lowered_body_names(
        r#"
use system.io

class Box<T>
    v T
    fn lt() bool
        return self.v < "a"
    fn get() T
        return self.v

fn main()
    let b = Box<int>(v: 3)
    println(f"{b.get()}")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("Box$int.get")),
        "the called method is compiled at the instance: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name.ends_with("Box$int.lt")),
        "an uncalled method must not be compiled at the instance: {names:?}"
    );
}

/// A class's copy of a trait default reads the trait's parameters at what the
/// class's clauses pin. Nothing calls this one, so its obligation on `int` is
/// never checked, and it is not compiled: `int` has no `<` against a string.
#[test]
fn a_trait_default_nothing_calls_is_not_compiled_for_a_class_pinning_it() {
    let names = lowered_body_names(
        r#"
use system.io

trait Op<T>
    fn keep(a T) T
    fn bad(a T) bool
        return a < "a"

class A implements Op<int>
    fn keep(a int) int
        return a

fn main()
    let x Op<int> = A()
    println(f"{x.keep(3)}")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("A.keep")),
        "the called method is compiled: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name.ends_with("A.bad")),
        "an uncalled default failing at the class's pins must not be compiled: {names:?}"
    );
}

/// A generic class runs a body its abstract ancestor declares at the
/// arguments each instance binds. Its copy under the class's bare name would
/// read the class's own parameters open, where no instance binds them, so it
/// is compiled only where a body names it, as the class's own methods are.
#[test]
fn a_body_an_abstract_ancestor_declares_is_not_compiled_at_a_generic_class_nothing_names() {
    let names = lowered_body_names(
        r#"
use system.io

abstract class Base<T>
    var v T
    fn get() T
        return self.v

class Child<U> extends Base<U>
    var n int

fn main()
    let c = Child<int>(v: 3, n: 1)
    println(f"{c.get()}")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("Child$int.get")),
        "the instance's copy is compiled: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name.ends_with("Child.get")),
        "no copy is compiled at the class's open parameters: {names:?}"
    );
}

/// The types a generic class's drop hook relays through: a generic function
/// handing its argument to a method of its type parameter, which `Keeper`
/// keeps and `Looker` only reads.
const RELAYING_HOOK_PRELUDE: &str = r#"
use system.collections.list

trait Shown
    fn id() int

trait Stash
    fn stash(x Shown) int

class Keeper implements Stash
    var kept List<Shown>
    fn init()
        self.kept = List<Shown>()
    public fn stash(x Shown) int
        self.kept.push(x)
        return self.kept.length()

class Looker implements Stash
    fn init()
        return
    public fn stash(x Shown) int
        return x.id()

fn hand<U implements Stash>(u U, x Shown) int
    return u.stash(x)
"#;

/// The names of the bodies lowered for `program` after
/// [`RELAYING_HOOK_PRELUDE`].
fn relaying_hook_body_names(program: &str) -> Vec<String> {
    lowered_body_names(&format!("{RELAYING_HOOK_PRELUDE}{program}"))
}

/// Whether one of `names` is a copy of `hand` at an argument no instance
/// binds, which disagrees with what each instance keeps.
fn has_open_relay(names: &[String]) -> bool {
    names
        .iter()
        .any(|name| name.contains("hand") && !name.contains("Looker") && !name.contains("Keeper"))
}

/// A generic class's shared drop hook reads its parameters open, and so does
/// every body it calls. Each instance runs the hook compiled for it, so the
/// shared one is compiled only where a value is released through the shared
/// thunk: a program building no instance compiles neither it nor the copy of
/// a generic function it calls.
#[test]
fn the_shared_drop_hook_of_a_generic_class_nothing_releases_is_not_compiled() {
    let names = relaying_hook_body_names(
        r#"
class Box<T implements Stash> implements Shown
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    fn drop(self)
        println(f"relayed {hand(self.item, self)}")

fn main()
    let _l = Looker()
    println("made")
"#,
    );
    assert!(
        !names.iter().any(|name| name.ends_with("Box.drop")),
        "no hook is compiled at the class's open parameters: {names:?}"
    );
    assert!(!has_open_relay(&names), "nor the copy it calls: {names:?}");
}

/// An instance's release runs the hook compiled for that instance, never the
/// shared one, so building a `Box<Looker>` compiles its own hook alone.
#[test]
fn an_instance_compiles_its_own_drop_hook_and_not_the_shared_one() {
    let names = relaying_hook_body_names(
        r#"
class Box<T implements Stash> implements Shown
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    fn drop(self)
        println(f"relayed {hand(self.item, self)}")

fn main()
    let _b = Box<Looker>(Looker(), 1)
    println("made")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("Box$Looker.drop")),
        "the instance's hook is compiled: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name.ends_with("Box.drop")),
        "the shared hook is not: {names:?}"
    );
    assert!(
        !has_open_relay(&names),
        "nor an open copy it calls: {names:?}"
    );
}

/// A body an abstract ancestor declares is compiled at a generic class's open
/// parameters only where something names it. The shared drop hook no longer
/// names it where nothing releases a value through the shared thunk, so the
/// ancestor's body, and the copy of the generic function it calls, are not
/// compiled at open parameters either.
#[test]
fn an_abstract_ancestor_body_only_the_shared_drop_hook_names_is_not_compiled() {
    let names = relaying_hook_body_names(
        r#"
abstract class Relay<T implements Stash>
    var item T
    fn relay(x Shown) int
        return hand(self.item, x)

class Box<U implements Stash> extends Relay<U> implements Shown
    var n int
    public fn id() int
        return self.n
    fn drop(self)
        println(f"relayed {self.relay(self)}")

fn main()
    let _l = Looker()
    println("made")
"#,
    );
    assert!(
        !names
            .iter()
            .any(|name| name.ends_with("Box.drop") || name.ends_with("Box.relay")),
        "no body is compiled at the class's open parameters: {names:?}"
    );
    assert!(!has_open_relay(&names), "nor the copy they call: {names:?}");
}

/// `Box`, whose `equals`, `hash`, `compare` and `clone`, the bodies a
/// container's thunks call, each relay the instance through `hand`.
const RELAYING_THUNKS: &str = r#"
class Box<T implements Stash> implements Shown, Comparable, Cloneable
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    public fn equals(other Self) bool
        return hand(self.item, self) == other.n
    public fn hash() int
        return hand(self.item, self)
    public fn compare(other Self) int
        return hand(self.item, self) - other.n
    public fn clone() Self
        return Box<T>(self.item, hand(self.item, self))
"#;

/// The shared bodies of [`RELAYING_THUNKS`] among `names`.
fn shared_thunk_bodies(names: &[String]) -> Vec<&String> {
    let shared = ["Box.equals", "Box.hash", "Box.compare", "Box.clone"];
    (names.iter())
        .filter(|name| shared.iter().any(|body| name.ends_with(body)))
        .collect()
}

/// A generic class's shared `equals`, `hash`, `compare` and `clone` read its
/// parameters open, and so does every body they call. A container asks an
/// element at its instance through the body compiled for that instance, so the
/// shared ones are compiled only where a value is held at arguments naming no
/// instance: a program building only `Box<Looker>` compiles neither them nor
/// the open copy of the generic function they call.
#[test]
fn the_shared_thunk_bodies_of_a_generic_class_nothing_holds_open_are_not_compiled() {
    let names = relaying_hook_body_names(&format!(
        "{RELAYING_THUNKS}{}",
        r#"
fn main()
    let a = Box<Looker>(Looker(), 1)
    let b = Box<Looker>(Looker(), 2)
    let c = a.clone()
    println(f"{a == b} {a < b} {a.hash()} {c.n}")
"#
    ));
    assert!(
        names
            .iter()
            .any(|name| name.ends_with("Box$Looker.compare")),
        "the instance's bodies are compiled: {names:?}"
    );
    assert!(
        shared_thunk_bodies(&names).is_empty(),
        "no thunk body is compiled at the class's open parameters: {names:?}"
    );
    assert!(!has_open_relay(&names), "nor the copy they call: {names:?}");
}

/// `Slot`, whose `sorted` sorts a list of the `Box<T>` a value carries, and a
/// program running `main`.
fn sorting_slot_body_names(main: &str) -> Vec<String> {
    relaying_hook_body_names(&format!(
        "{RELAYING_THUNKS}{}{main}",
        r#"
enum Slot<T implements Stash>
    Empty
    Full(Box<T>)

    fn sorted() int
        match self
            Slot.Empty: return 0
            Slot.Full(b)
                var l = List<Box<T>>()
                l.push(b)
                l.sort()
                return l.length()

fn main()
"#
    ))
}

/// A method of a generic enum called on a value no use named an argument of is
/// compiled at the enum's open parameter, where a list of `Box<T>` it sorts is
/// held at arguments naming no instance and asks its elements through the
/// shared thunks, so the shared bodies are compiled there.
#[test]
fn the_shared_thunk_bodies_are_compiled_where_a_body_holds_the_class_at_its_open_parameter() {
    let names = sorting_slot_body_names(
        r#"    let s = Slot.Empty
    println(f"{s.sorted()}")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("Box.compare")),
        "the list of `Box<T>` orders through the shared `compare`: {names:?}"
    );
    assert!(has_open_relay(&names), "with the copy it calls: {names:?}");
}

/// The payload a later store gives a value written as `Slot.Empty` names the
/// value's type, so its method is compiled at that instance and nothing is
/// compiled at the class's open parameter.
#[test]
fn a_value_a_later_store_names_compiles_no_shared_thunk_body() {
    let names = sorting_slot_body_names(
        r#"    var s = Slot.Empty
    s = Slot.Full(Box<Looker>(Looker(), 7))
    println(f"{s.sorted()}")
"#,
    );
    assert!(
        names
            .iter()
            .any(|name| name.ends_with("Box$Looker.compare")),
        "the list orders at the payload's instance: {names:?}"
    );
    assert!(
        shared_thunk_bodies(&names).is_empty(),
        "no thunk body is compiled at the class's open parameters: {names:?}"
    );
    assert!(!has_open_relay(&names), "nor the copy they call: {names:?}");
}

/// `Box`, whose drop hook relays a field through `hand`, and the head of
/// `Slot`, an enum with a payload-less variant beside one carrying a `Box<T>`.
const SLOT_OF_BOX: &str = r#"
class Box<T implements Stash> implements Shown
    public var item T
    public var n int
    fn init(item T, n int)
        self.item = item
        self.n = n
    public fn id() int
        return self.n
    fn drop(self)
        println(f"relayed {hand(self.item, self)}")

enum Slot<T implements Stash>
    Empty
    Full(Box<T>)
"#;

/// The names of the bodies lowered for `program` after [`SLOT_OF_BOX`]: the
/// methods of `Slot`, if any, then the rest of the program.
fn slot_of_box_body_names(program: &str) -> Vec<String> {
    relaying_hook_body_names(&format!("{SLOT_OF_BOX}{program}"))
}

/// A payload-less variant no use named an argument of is held at its enum's
/// open arguments, and released through the enum's shared thunk. No such value
/// carries a `Box`, so Box's shared hook is not compiled, nor the open copy of
/// the generic function it calls.
#[test]
fn a_payload_less_variant_held_with_no_arguments_compiles_no_shared_drop_hook() {
    let names = slot_of_box_body_names(
        r#"
fn main()
    let s = Slot.Empty
    match s
        Slot.Empty: println("empty")
        Slot.Full(_): println("full")
"#,
    );
    assert!(
        !names.iter().any(|name| name.ends_with("Box.drop")),
        "an `Empty` carries no `Box<T>` to Box's shared thunk: {names:?}"
    );
    assert!(!has_open_relay(&names), "nor the copy it calls: {names:?}");
}

/// A `Full` stored into a value written as `Slot.Empty` names the value's
/// type, so it is released through the thunk of that instance and Box's shared
/// hook is not compiled, even beside another value that is only ever empty.
#[test]
fn a_value_a_later_store_gives_a_payload_compiles_no_shared_drop_hook() {
    let names = slot_of_box_body_names(
        r#"
fn main()
    let empty = Slot.Empty
    var s = Slot.Empty
    s = Slot.Full(Box<Looker>(Looker(), 7))
    match s
        Slot.Empty: println("empty")
        Slot.Full(_): println("full")
    match empty
        Slot.Empty: println("empty")
        Slot.Full(_): println("full")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("Box$Looker.drop")),
        "the payload is released through its instance's hook: {names:?}"
    );
    assert!(
        !names.iter().any(|name| name.ends_with("Box.drop")),
        "nothing releases a `Box<T>` through Box's shared thunk: {names:?}"
    );
    assert!(
        !has_open_relay(&names),
        "nor calls the open copy: {names:?}"
    );
}

/// A method of a generic enum called on a value no use named an argument of is
/// compiled at the enum's open parameter, where it holds a `Slot<T>` its
/// caller may have filled, so Box's shared hook is compiled.
#[test]
fn the_shared_drop_hook_is_compiled_where_a_body_holds_the_enum_at_its_open_parameter() {
    let names = slot_of_box_body_names(
        r#"
    fn filled() int
        match self
            Slot.Empty: return 0
            Slot.Full(_): return 1

fn main()
    let s = Slot.Empty
    println(f"{s.filled()}")
"#,
    );
    assert!(
        names.iter().any(|name| name.ends_with("Slot.filled")),
        "the method is compiled at the open parameter: {names:?}"
    );
    assert!(
        names.iter().any(|name| name.ends_with("Box.drop")),
        "a `Slot<T>` may release a `Box<T>` through Box's shared thunk: {names:?}"
    );
}

/// A generic method nothing calls applies an operator to a string, so the
/// type checker never judged it at the types its operands have. Nothing names
/// its open template either, so no body of it is compiled: no body keeps an
/// ordering instruction on a string.
#[test]
fn an_uncalled_generic_method_applying_an_operator_to_a_string_is_not_compiled() {
    let bodies = Pipeline::new()
        .get_gpu_mir_bodies(
            r#"
use system.io

class Box<T>
    v T
    fn lt() bool
        return self.v < "a"
    fn get() T
        return self.v

fn main()
    let b = Box<int>(v: 3)
    println(f"{b.get()}")
"#,
        )
        .expect("lowering");
    let text: Vec<(String, String)> = bodies
        .iter()
        .map(|(name, body)| (name.clone(), body.to_string()))
        .collect();
    let lt: Vec<&(String, String)> = text
        .iter()
        .filter(|(name, _)| name.ends_with(".lt"))
        .collect();
    assert!(
        lt.is_empty(),
        "no body of `lt` is lowered: {:?}",
        text.iter().map(|(n, _)| n).collect::<Vec<_>>()
    );
}

/// An explicit level wins; `release` alone means 3; neither means 0.
#[test]
fn test_resolve_opt_level_prefers_the_explicit_level() {
    assert_eq!(BuildOptions::resolve_opt_level(false, None), 0);
    assert_eq!(BuildOptions::resolve_opt_level(true, None), 3);
    assert_eq!(BuildOptions::resolve_opt_level(true, Some(0)), 0);
    assert_eq!(BuildOptions::resolve_opt_level(false, Some(2)), 2);
}

/// `--profile` builds release code at release's level and keeps frame
/// pointers; `--release` alone keeps none; an explicit level still wins.
#[test]
fn test_profile_selects_release_code_with_frame_pointers() {
    let mode = |release, profile, level| CodegenMode::from_flags(release, profile, level);
    let profiled = CodegenMode {
        release: true,
        opt_level: 3,
        preserve_frame_pointers: true,
    };
    assert_eq!(mode(false, true, None), profiled);
    assert_eq!(mode(true, true, None), profiled);
    assert_eq!(
        mode(true, false, None),
        CodegenMode {
            preserve_frame_pointers: false,
            ..profiled
        }
    );
    assert_eq!(mode(false, true, Some(1)).opt_level, 1);
    assert_eq!(mode(false, false, None), CodegenMode::default());
}

/// A profile build writes its line map whether or not it was asked for, once;
/// any other build writes what was asked.
#[test]
fn listing_written_by_adds_the_line_map_to_a_profile_build_only() {
    let profile = CodegenMode::from_flags(false, true, None);
    let release = CodegenMode::from_flags(true, false, None);
    assert_eq!(
        Listing::written_by(vec![Listing::Mir], profile),
        vec![Listing::Mir, Listing::Lines]
    );
    assert_eq!(
        Listing::written_by(vec![Listing::Lines], profile),
        vec![Listing::Lines]
    );
    assert_eq!(
        Listing::written_by(vec![Listing::Clif], release),
        vec![Listing::Clif]
    );
    assert!(Listing::written_by(Vec::new(), release).is_empty());
}
