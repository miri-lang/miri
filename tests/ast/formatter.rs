// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Canonical formatter round-trip tests.
//!
//! The formatter's contract is that rendering is a fixed point: text rendered
//! from an AST parses back to a program that renders to the same text. That is
//! the property a tool relies on when it reads a declaration and later anchors
//! an edit against the bytes it read.

mod types;

use miri::ast::formatter;
use miri::ast::Program;
use miri::lexer::Lexer;
use miri::parser::Parser;

/// Parse source the way `miri view` does: no normalization, no script-mode
/// wrapping, so the AST holds exactly what was written.
fn parse(source: &str) -> Result<Program, String> {
    let mut lexer = Lexer::new(source);
    let mut parser = Parser::new(&mut lexer, source);
    parser.parse().map_err(|error| format!("{:?}", error))
}

/// Render source and assert that re-parsing and re-rendering reproduces it.
fn assert_render_is_a_fixed_point(source: &str) -> String {
    let program = match parse(source) {
        Ok(program) => program,
        Err(error) => panic!("the fixture itself does not parse: {error}\n---\n{source}"),
    };
    let once = formatter::program(&program, source).text;

    let reparsed = match parse(&once) {
        Ok(program) => program,
        Err(error) => panic!("rendered text does not parse: {error}\n--- rendered ---\n{once}"),
    };
    let twice = formatter::program(&reparsed, &once).text;

    assert_eq!(
        once, twice,
        "rendering is not a fixed point\n--- first ---\n{once}\n--- second ---\n{twice}"
    );
    once
}

/// Assert the AST survives a render/re-parse cycle unchanged.
fn assert_ast_survives(source: &str) {
    let before = parse(source).expect("fixture parses");
    let rendered = formatter::program(&before, source).text;
    let after = parse(&rendered).expect("rendered text parses");
    assert_eq!(
        before, after,
        "the AST changed across a render cycle\n--- rendered ---\n{rendered}"
    );
}

#[test]
fn test_function_with_a_body_round_trips() {
    let rendered = assert_render_is_a_fixed_point("fn main()\n    println(\"Hello, World!\")\n");
    assert!(rendered.contains("fn main()"), "got: {rendered}");
    assert_ast_survives("fn main()\n    println(\"Hello, World!\")\n");
}

#[test]
fn test_a_runtime_declaration_keeps_its_type_parameters() {
    let source =
        "@element(\"item\")\n@returns_element\nruntime \"core\" fn miri_rt_echo<T>(item T) T\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert!(
        rendered.contains("fn miri_rt_echo<T>(item T) T"),
        "got: {rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_parameters_render_without_a_colon() {
    let rendered = assert_render_is_a_fixed_point("fn add(a int, b int) int\n    return a + b\n");
    assert!(
        rendered.contains("fn add(a int, b int) int"),
        "parameters must render as `name Type`, got: {rendered}"
    );
}

#[test]
fn test_destructuring_bindings_render_as_written() {
    let source = "fn main()\n    var (low, (high, _)) = pair(), step = 2\n    for (first, second), index in pairs\n        println(first)\n    for name, (start, end) in spans\n        println(name)\n";
    assert_renders_as_written(source);
    assert_render_is_a_fixed_point(source);
    assert_ast_survives(source);
}

#[test]
fn test_bindings_render_without_a_colon() {
    let rendered =
        assert_render_is_a_fixed_point("fn main()\n    let total int = 1\n    var seen = 2\n");
    assert!(rendered.contains("let total int = 1"), "got: {rendered}");
    assert!(rendered.contains("var seen = 2"), "got: {rendered}");
}

#[test]
fn test_string_escapes_survive_a_round_trip() {
    assert_ast_survives("fn main()\n    let s = \"a\\nb\\tc\\\\d\\\"e\"\n    println(s)\n");
}

#[test]
fn test_float_literals_keep_their_decimal_point() {
    let rendered =
        assert_render_is_a_fixed_point("fn main()\n    let ratio = 1.0\n    println(ratio)\n");
    assert!(
        rendered.contains("1.0"),
        "a float must not render as an integer, got: {rendered}"
    );
    assert_ast_survives("fn main()\n    let ratio = 1.0\n    println(ratio)\n");
}

#[test]
fn test_nested_blocks_keep_their_indentation() {
    let source = "\
fn classify(value int) int
    if value > 0
        if value > 10
            return 2
        return 1
    else
        return 0
";
    let rendered = assert_render_is_a_fixed_point(source);
    assert!(
        rendered.contains("\n            return 2"),
        "got: {rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_precedence_is_preserved_without_redundant_parentheses() {
    let rendered =
        assert_render_is_a_fixed_point("fn main()\n    let x = 1 + 2 * 3\n    println(x)\n");
    assert!(
        rendered.contains("1 + 2 * 3"),
        "no parentheses are needed here, got: {rendered}"
    );
    assert_ast_survives("fn main()\n    let x = (1 + 2) * 3\n    println(x)\n");
}

#[test]
fn test_bitwise_operators_keep_their_additive_binding() {
    // `|`, `&` and `^` bind with `+`, not at the logical levels the `and` /
    // `or` keywords occupy, so parentheses around an additive operand must
    // survive: dropping them would re-associate the expression.
    assert_ast_survives("fn main()\n    let x = 1 & (2 + 3)\n    println(x)\n");
    assert_ast_survives("fn main()\n    let x = 1 | (2 - 3)\n    println(x)\n");
    assert_ast_survives("fn main()\n    let x = 1 ^ (2 + 3)\n    println(x)\n");
    assert_ast_survives("fn main()\n    let x = (1 & 2) + 3\n    println(x)\n");
}

#[test]
fn test_bitwise_compound_assignments_render_as_written() {
    let source =
        "fn main()\n    var x = 6\n    x &= 3\n    x |= 8\n    x ^= x | 1\n    println(x)\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert_eq!(rendered, source);
    assert_ast_survives(source);
}

#[test]
fn test_an_inline_body_stays_inline() {
    // `body <- COLON statement / block`: the parser records which form was
    // written, so rendering a colon body as a block would wrap it in a `Block`
    // it never had.
    let rendered = assert_render_is_a_fixed_point("fn one() int: 1\n");
    assert!(rendered.contains("fn one() int: 1"), "got: {rendered}");
    assert_ast_survives("fn one() int: 1\n");
}

#[test]
fn test_an_infinite_float_constant_round_trips() {
    // Infinity has no finite decimal spelling; it is reached by overflow.
    assert_ast_survives("const INF = 1e309\n");
}

#[test]
fn test_collection_types_render_in_source_syntax() {
    let rendered = assert_render_is_a_fixed_point(
        "fn totals(values [int], lookup {String: int}, tags {String}) [int]\n    return values\n",
    );
    assert!(rendered.contains("values [int]"), "got: {rendered}");
    assert!(rendered.contains("lookup {String: int}"), "got: {rendered}");
    assert!(rendered.contains("tags {String}"), "got: {rendered}");
}

#[test]
fn test_class_with_methods_round_trips() {
    let source = "\
class Point
    public x int
    public y int

    fn length() int
        return self.x + self.y
";
    assert_render_is_a_fixed_point(source);
}

#[test]
fn test_enum_round_trips() {
    let source = "\
enum Color
    Red
    Green
    Blue
";
    assert_render_is_a_fixed_point(source);
}

#[test]
fn test_match_round_trips() {
    let source = "\
fn name(value int) String
    match value
        1
            return \"one\"
        default
            return \"many\"
";
    assert_render_is_a_fixed_point(source);
}

#[test]
fn test_a_payload_place_pattern_renders_as_written() {
    let source = "\
fn insert(root out Node?, v int)
    match root
        Some(var cur)
            insert(out cur.left, v)
        None
            return
";
    assert_renders_as_written(source);
    assert_render_is_a_fixed_point(source);
    assert_ast_survives(source);
}

/// The mark a call writes before an argument stays where it is written, and a
/// binding named `out` handed over unmarked gains none.
#[test]
fn test_an_out_argument_renders_as_written() {
    let source = "\
fn main()
    var out = [1, 2]
    step(out out[0], 1)
    step(out, k)
    fill(out out).launch(grid, block)
    println(f\"{bump(out k)}\")
    step(by: 1, at: out out[0])
    step(out out[1], by: out)
    fill(dst: out out).launch(grid, block)
    println(f\"{bump(n: out k)}\")
";
    assert_renders_as_written(source);
    assert_render_is_a_fixed_point(source);
    assert_ast_survives(source);
}

#[test]
fn test_loops_round_trip() {
    let source = "\
fn main()
    for i in 0..10
        println(i)
    var n = 0
    while n < 3
        n = n + 1
";
    assert_render_is_a_fixed_point(source);
}

#[test]
fn test_spans_delimit_exactly_the_rendered_declaration() {
    let source = "fn first()\n    println(\"a\")\n\nfn second()\n    println(\"b\")\n";
    let program = parse(source).expect("fixture parses");
    let rendered = formatter::program(&program, source);

    let names: Vec<_> = rendered
        .spans
        .iter()
        .filter_map(|span| span.name.clone())
        .collect();
    assert_eq!(names, vec!["first".to_string(), "second".to_string()]);

    for span in &rendered.spans {
        let slice = &rendered.text[span.start..span.end];
        let name = span.name.clone().unwrap_or_default();
        assert!(
            slice.starts_with(&format!("fn {name}")),
            "span for {name} does not delimit its declaration: {slice:?}"
        );
    }
}

#[test]
fn test_the_repository_corpus_renders_as_a_fixed_point() {
    on_a_deep_stack(|| {
        let mut checked = 0;
        let mut failures = Vec::new();

        for path in miri_sources() {
            let source = std::fs::read_to_string(&path).expect("a listed source file is readable");
            // Only files the parser already accepts can say anything about the
            // formatter; a file that never parsed is not a formatter failure.
            let Ok(program) = parse(&source) else {
                continue;
            };
            checked += 1;

            let once = formatter::program(&program, &source).text;
            match parse(&once) {
                Ok(reparsed) => {
                    let twice = formatter::program(&reparsed, &once).text;
                    if once != twice {
                        failures.push(format!("{}: not a fixed point", path.display()));
                    }
                    // Idempotence alone would also hold for a formatter that
                    // mangled a construct the same way every time, so the tree
                    // itself has to come back equal.
                    if program != reparsed {
                        failures.push(format!(
                            "{}: the AST changed across a render",
                            path.display()
                        ));
                    }
                }
                Err(error) => failures.push(format!(
                    "{}: rendered text rejected: {error}",
                    path.display()
                )),
            }
        }

        assert!(checked > 0, "the corpus scan found no parseable sources");
        assert!(
            failures.is_empty(),
            "{} of {checked} corpus files failed:\n{}",
            failures.len(),
            failures.join("\n")
        );
    });
}

/// Every `.mi` file in the repository's own source and example trees.
fn miri_sources() -> Vec<std::path::PathBuf> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    for directory in ["src", "examples", "tests", "conformance", "evals", "docs"] {
        collect(&root.join(directory), &mut found);
    }
    found.sort();
    found
}

/// Run `body` on a thread with room for the parser's recursion.
///
/// The corpus includes fixtures written to push the parser to its nesting
/// limit. The limit is reported as a diagnostic, but reaching it costs stack,
/// and a test thread's default is not enough to get there — the run aborts
/// before the parser can refuse.
fn on_a_deep_stack(body: impl FnOnce() + Send + 'static) {
    const STACK: usize = 16 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(body)
        .expect("the scan thread starts")
        .join()
        .expect("the scan thread finishes");
}

/// Collect `.mi` files under `directory`, depth first.
fn collect(directory: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "mi") {
            found.push(path);
        }
    }
}

/// Every comment written in `source`, in the order the lexer meets them.
fn comments_in(source: &str) -> Vec<String> {
    let mut lexer = Lexer::new(source);
    for token in lexer.by_ref() {
        if token.is_err() {
            panic!("the fixture lexes: {source}");
        }
    }
    let mut found = lexer.take_leading_comments();
    found.extend(lexer.take_trailing_comments());
    // Deliberately unsorted: order is part of what must survive, so that a
    // render which keeps every comment but moves one is still a failure.
    found.into_iter().map(|comment| comment.text).collect()
}

#[test]
fn test_a_whole_program_renders_with_its_comments() {
    let source = "// what the helper is for\nfn helper() int\n    // the answer\n    return 1 // beside it\n";
    let program = parse(source).expect("the fixture parses");

    let rendered = formatter::program(&program, source).text;

    assert!(
        rendered.contains("// what the helper is for"),
        "a comment above a declaration survives: {rendered}"
    );
    assert!(
        rendered.contains("// the answer"),
        "a comment inside a body survives: {rendered}"
    );
    assert!(
        rendered.contains("// beside it"),
        "a comment after code survives: {rendered}"
    );
}

#[test]
fn test_a_single_declaration_renders_without_its_comments() {
    let source = "fn helper() int\n    // the answer\n    return 1\n";
    let program = parse(source).expect("the fixture parses");

    let rendered = formatter::declaration(&program.body[0]).text;

    assert!(
        !rendered.contains("// the answer"),
        "an anchor is matched against this text, so a comment must not appear \
         in it — otherwise `--old` could match inside a comment and edit it: {rendered}"
    );
}

#[test]
fn test_the_repository_corpus_keeps_every_comment_through_a_render() {
    on_a_deep_stack(|| {
        let mut checked = 0;
        let mut failures = Vec::new();

        for path in miri_sources() {
            let source = std::fs::read_to_string(&path).expect("a listed source file is readable");
            let Ok(program) = parse(&source) else {
                continue;
            };
            checked += 1;

            let rendered = formatter::program(&program, &source).text;
            let before = comments_in(&source);
            let after = comments_in(&rendered);
            if before != after {
                failures.push(format!(
                    "{}: {} comments in, {} out",
                    path.display(),
                    before.len(),
                    after.len()
                ));
            }
        }

        assert!(checked > 0, "the corpus scan found no parseable sources");
        assert!(
            failures.is_empty(),
            "{} of {checked} corpus files lost or gained a comment:\n{}",
            failures.len(),
            failures.join("\n")
        );
    });
}

#[test]
fn test_a_field_written_without_a_keyword_renders_without_one() {
    let source = "class Order\n    total int\n    var count int\n";
    let program = parse(source).expect("the fixture parses");

    let rendered = formatter::program(&program, source).text;

    assert!(
        rendered.contains("    total int"),
        "a field written with no mutability keyword keeps none: {rendered}"
    );
    assert!(
        !rendered.contains("var total"),
        "rendering must not invent a keyword the author did not write: {rendered}"
    );
    assert!(
        rendered.contains("    var count int"),
        "a field written `var` keeps it: {rendered}"
    );
}

#[test]
fn test_a_block_comment_survives_a_render() {
    // `fmt` rewrites a file from its tree. A comment form the tree does not
    // carry is a comment the rewrite deletes, so both forms are recorded.
    let source = "fn helper(a int) int\n    /* block note */\n    let t = a + 1\n    return t\n";
    let program = parse(source).expect("the fixture parses");

    let rendered = formatter::program(&program, source).text;

    assert!(
        rendered.contains("/* block note */"),
        "a block comment survives the render: {rendered}"
    );
}

#[test]
fn test_a_comment_below_the_last_statement_survives_a_render() {
    // Nothing follows these comments to claim them as leading, so without an
    // explicit home they would be dropped — and `fmt` rewrites from the tree,
    // so a dropped comment is a deleted one.
    let source = "fn add(a int, b int) int\n    return a + b\n    // tail of the body\n";
    let program = parse(source).expect("the fixture parses");

    let rendered = formatter::program(&program, source).text;

    assert!(
        rendered.contains("// tail of the body"),
        "the comment below the last statement survives: {rendered}"
    );
}

#[test]
fn test_alternative_patterns_render_with_the_bar_the_parser_reads() {
    // The parser separates a branch's alternative patterns with `|`. Rendering
    // them with a comma produced text the parser rejected, so `miri fmt`
    // refused every file holding such an arm.
    let rendered = assert_render_is_a_fixed_point(
        "
fn describe(n int) String
    match n
        1 | 2: \"small\"
        _: \"other\"
",
    );

    assert!(
        rendered.contains("1 | 2"),
        "alternatives belong to one branch and keep the bar, got:\n{rendered}"
    );
    assert!(
        !rendered.contains("1, 2"),
        "a comma would read as two branches of an inline match, got:\n{rendered}"
    );
}

#[test]
fn test_a_branch_with_alternatives_and_a_block_body_survives_a_render() {
    assert_ast_survives(
        "
fn describe(n int) String
    match n
        1 | 2 | 3:
            let label = \"small\"
            label
        _
            \"other\"
",
    );
}

#[test]
fn test_constructor_bindings_keep_their_commas() {
    // The comma inside a constructor pattern separates bindings rather than
    // alternatives, and must not follow the bar.
    let rendered = assert_render_is_a_fixed_point(
        "
fn describe(p Pair) int
    match p
        Pair.Both(a, b): a + b
        _: 0
",
    );

    assert!(
        rendered.contains("Both(a, b)"),
        "bindings stay comma-separated, got:\n{rendered}"
    );
}

#[test]
fn test_a_block_bodied_function_expression_keeps_its_block() {
    // A block holding one expression and a bare expression body are different
    // trees. Rendering the first as the second hands back a program that
    // parses to something else, which the fixed-point contract forbids.
    assert_ast_survives(
        "
fn main()
    let bare = fn(x int) int
        x + 100
    println(f\"{bare(2)}\")
",
    );
}

#[test]
fn test_an_inline_function_expression_body_stays_on_its_line() {
    let rendered = assert_render_is_a_fixed_point(
        "
fn main()
    let inline = fn(x int) int: x + 1
    println(f\"{inline(2)}\")
",
    );

    assert!(
        rendered.contains("fn(x int) int: x + 1"),
        "a body written on the header's line stays there, got:\n{rendered}"
    );
}

/// Every place the `public` keyword can be written, and the declaration it
/// precedes.
///
/// `public` is the default visibility, so nothing about the program changes
/// when it is dropped — which is exactly why nothing caught the formatter
/// dropping it. A file rewritten without it differs from the author's in every
/// declaration, and the difference is invisible to a gate that only asks
/// whether rendering reaches a fixed point.
const PUBLIC_DECLARATIONS: &[&str] = &[
    "public fn helper() int\n    1\n",
    "public const LIMIT = 4\n",
    "public let seed = 1\n",
    "public var count = 0\n",
    "public type Alias is int\n",
    "public enum Colour\n    Red\n    Green\n",
    "public struct Point\n    x int\n    y int\n",
    "public trait Named\n    fn name() String\n",
    "public class Holder\n    public var value int\n    public fn value_of() int: self.value\n",
];

#[test]
fn test_public_survives_a_round_trip() {
    for source in PUBLIC_DECLARATIONS {
        let rendered = assert_render_is_a_fixed_point(source);
        assert!(
            rendered.contains("public "),
            "the `public` the source wrote was dropped\n--- source ---\n{source}--- rendered ---\n{rendered}"
        );
    }
}

#[test]
fn test_a_declaration_written_without_public_does_not_gain_it() {
    let rendered = assert_render_is_a_fixed_point("fn helper() int\n    1\n");
    assert!(
        !rendered.contains("public"),
        "a keyword the source never wrote must not appear, got:\n{rendered}"
    );
}

#[test]
fn test_public_is_kept_on_every_member_of_a_class() {
    let rendered = assert_render_is_a_fixed_point(
        "public class Holder\n    private var hidden int\n    public var shown int\n    public fn shown_value() int: self.shown\n",
    );

    assert_eq!(
        rendered.matches("public ").count(),
        3,
        "each declaration keeps the keyword it was written with, got:\n{rendered}"
    );
    assert!(
        rendered.contains("private var hidden"),
        "private is unaffected, got:\n{rendered}"
    );
}

#[test]
fn test_abstract_survives_a_round_trip() {
    let rendered = assert_render_is_a_fixed_point(
        "public trait Sized\n    abstract fn length() int\n    fn is_empty() bool: self.length() == 0\n",
    );

    assert!(
        rendered.contains("abstract fn length()"),
        "the `abstract` the source wrote was dropped, got:\n{rendered}"
    );
    assert_eq!(
        rendered.matches("abstract").count(),
        1,
        "only the member written `abstract` gets the keyword, got:\n{rendered}"
    );
}

#[test]
fn test_an_abstract_class_keeps_the_keyword_on_class_and_method() {
    let rendered = assert_render_is_a_fixed_point(
        "abstract class Shape\n    abstract fn area() int\n    fn describe() String: \"shape\"\n",
    );

    assert!(
        rendered.contains("abstract class Shape"),
        "got:\n{rendered}"
    );
    assert!(rendered.contains("abstract fn area()"), "got:\n{rendered}");
}

#[test]
fn test_a_deprecated_attribute_keyword_is_written_back_not_deleted() {
    let source = "must_use enum Status\n    Ok\n    Failed\n";
    let rendered = assert_render_is_a_fixed_point(source);

    assert!(
        rendered.contains("must_use enum Status"),
        "the attribute must survive in the spelling it was written in, got:\n{rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_a_negation_of_a_negation_does_not_become_a_decrement() {
    let source = "fn main()\n    let x = 5\n    let y = - - x\n    println(f\"{y}\")\n";
    let rendered = assert_render_is_a_fixed_point(source);

    assert!(
        !rendered.contains("--"),
        "two negations written apart must not be joined into the decrement token, got:\n{rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_a_prefix_decrement_is_written_back_in_front_of_its_operand() {
    // The grammar has no postfix `--`, so rendering one produces text the
    // parser cannot read back. The operator is reported by the type checker,
    // not the parser, so the formatter still meets it.
    let source = "fn main()\n    var x = 10\n    let y = --x\n    println(f\"{y}\")\n";
    let rendered = assert_render_is_a_fixed_point(source);

    assert!(
        rendered.contains("--x"),
        "the operator stays in front of its operand, got:\n{rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_an_anonymous_parameter_is_not_preceded_by_a_space() {
    let rendered = assert_render_is_a_fixed_point(
        "fn apply(values [int], f fn(int, int) int) int\n    f(values[0], values[1])\n",
    );

    assert!(
        rendered.contains("fn(int, int) int"),
        "a parameter with no name has nothing to separate from its type, got:\n{rendered}"
    );
}

#[test]
fn test_a_bare_self_parameter_stays_bare() {
    let rendered = assert_render_is_a_fixed_point(
        "class Handle\n    var raw int\n    fn drop(self)\n        self.raw = 0\n",
    );

    assert!(
        rendered.contains("fn drop(self)"),
        "`self` carries its own type, so none is written, got:\n{rendered}"
    );
}

/// Numbers a source can spell in more than one way, each written the way an
/// author would write it.
///
/// The tree keeps a number's value, not its spelling, so rendering from the
/// tree alone replaces every one of these with the decimal it happens to
/// print. A file rewritten that way still runs and still means the same thing,
/// which is why nothing noticed: `0xFFFF` simply becomes `65535`, and the
/// reason the author wrote it in hex is gone.
const NUMERIC_SPELLINGS: &[&str] = &[
    "0b1010",
    "0o755",
    "0xFFFF",
    "1_000_000",
    "3.14159265358979323846",
    "0.00002",
    "1e300",
];

#[test]
fn test_a_number_keeps_the_spelling_it_was_written_with() {
    for spelling in NUMERIC_SPELLINGS {
        let source = format!("fn main()\n    let value = {}\n", spelling);
        let rendered = assert_render_is_a_fixed_point(&source);
        assert!(
            rendered.contains(spelling),
            "the spelling `{spelling}` was replaced, got:\n{rendered}"
        );
    }
}

#[test]
fn test_a_number_the_tree_alone_can_spell_is_unchanged() {
    let rendered = assert_render_is_a_fixed_point("fn main()\n    let value = 42\n");
    assert!(rendered.contains("let value = 42"), "got:\n{rendered}");
}

/// The words `text` is written with: every keyword, identifier and number in
/// it, in the order the lexer meets them.
///
/// Punctuation is left out because the formatter is allowed to move it — it
/// drops a grouping parenthesis that changes nothing and writes a body as an
/// indented block rather than after a colon. A word is different: the
/// formatter has no reason to write one the source did not, and no right to
/// drop one the source did — a collection type written `List<T>` included,
/// which comes back spelled that way rather than as `[T]`.
fn words_in(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for token in Lexer::new(text) {
        let Ok((_, span)) = token else {
            break;
        };
        let Some(lexeme) = text.get(span.start..span.end) else {
            continue;
        };
        let is_word = lexeme
            .chars()
            .next()
            .is_some_and(|first| first.is_alphanumeric() || first == '_')
            && lexeme
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.');
        if is_word {
            words.push(lexeme.to_string());
        }
    }
    words
}

#[test]
fn test_the_repository_corpus_keeps_every_word_it_was_written_with() {
    on_a_deep_stack(|| {
        let mut checked = 0;
        let mut failures = Vec::new();

        for path in miri_sources() {
            let source = std::fs::read_to_string(&path).expect("a listed source file is readable");
            let Ok(program) = parse(&source) else {
                continue;
            };
            checked += 1;

            let rendered = formatter::program(&program, &source).text;
            // Sorted, because a canonicalization may reorder words without
            // losing any: an `if x > a: x else: a` is written back in the
            // conditional-expression spelling, `x if x > a else a`. What the gate
            // is looking for is a word that went missing, not a word that moved.
            let mut before = words_in(&source);
            let mut after = words_in(&rendered);
            before.sort();
            after.sort();
            if before == after {
                continue;
            }
            let missing: Vec<&String> = before
                .iter()
                .filter(|word| !after.contains(word))
                .take(4)
                .collect();
            let added: Vec<&String> = after
                .iter()
                .filter(|word| !before.contains(word))
                .take(4)
                .collect();
            failures.push(format!(
                "{}: dropped {:?}, invented {:?}",
                path.display(),
                missing,
                added
            ));
        }

        assert!(checked > 0, "the corpus scan found no parseable sources");
        assert!(
            failures.is_empty(),
            "{} of {checked} corpus files came back missing a word they were written with:\n{}",
            failures.len(),
            failures.join("\n")
        );
    });
}

#[test]
fn test_a_blank_line_between_declarations_survives_a_render() {
    let source = "struct A\n    x int\n\nstruct B\n    y int\n";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

#[test]
fn test_declarations_written_together_stay_together() {
    let source = "use system.io\nuse system.math\n\nfn main()\n    println(\"ok\")\n";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

#[test]
fn test_a_run_of_blank_lines_renders_as_one() {
    let source = "fn a() int\n    return 1\n\n\n\nfn b() int\n    return 2\n";
    assert_eq!(
        assert_render_is_a_fixed_point(source),
        "fn a() int\n    return 1\n\nfn b() int\n    return 2\n"
    );
}

#[test]
fn test_a_blank_line_below_a_file_header_comment_survives_a_render() {
    let source = "// SPDX-License-Identifier: Apache-2.0\n// Copyright\n\n// What main does.\nfn main()\n    println(\"ok\")\n";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

#[test]
fn test_blank_lines_between_members_and_statements_survive_a_render() {
    let source = "\
class Counter
    var count int

    fn bump() int
        let next = self.count + 1

        return next

    @deprecated(\"use bump\")
    fn old() int
        return 0
";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

/// `@must_use` on a function, a method and a trait method is written back.
#[test]
fn test_must_use_on_functions_and_methods_is_kept() {
    let source = "\
@must_use
fn put(x int) bool
    return x > 0

class Store
    @must_use
    fn set(v int) bool
        return v > 0

trait Writer
    @must_use
    fn write(text String) bool
";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

/// An attribute on a trait is part of the program: a rewrite keeps it.
#[test]
fn test_an_attribute_on_a_trait_is_kept() {
    let source = "\
@copy_trait
public trait Duplicable
    fn clone() Self
";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

#[test]
fn test_a_collection_type_keeps_the_spelling_it_was_written_with() {
    let source = "\
fn audit(names List<String>, seen Set<int>, grid Array<int, 3>, pair Tuple<int, int>) Map<String, int>
    let counts Map<String, int> = Map<String, int>()
    return counts

fn sugar(names [String], seen {int}, grid [int; 3], pair (int, int)) {String: int}
    return {}
";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

#[test]
fn test_a_collection_type_rendered_from_the_tree_alone_is_written_in_sugar() {
    let program = parse("fn audit(names List<String>) Map<String, int>\n    return names\n")
        .expect("the fixture parses");
    let rendered = formatter::declaration(&program.body[0]).text;
    assert!(
        rendered.starts_with("fn audit(names [String]) {String: int}"),
        "a tree with no source to read renders the sugar, got: {rendered}"
    );
}

/// How many separate places `text` holds one or more blank lines between two
/// lines that are not blank.
///
/// Counted over text rather than over the tree, so it sees a blank line
/// wherever one was written — above an attribute, between two comments, inside
/// a body — without depending on where the parser recorded a statement's start.
fn blank_line_separations(text: &str) -> usize {
    let mut separations = 0;
    let mut seen_code = false;
    let mut pending_blank = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            pending_blank = seen_code;
            continue;
        }
        if pending_blank {
            separations += 1;
            pending_blank = false;
        }
        seen_code = true;
    }
    separations
}

#[test]
fn test_the_repository_corpus_keeps_every_blank_line_it_was_written_with() {
    on_a_deep_stack(|| {
        let mut checked = 0;
        let mut failures = Vec::new();

        for path in miri_sources() {
            let source = std::fs::read_to_string(&path).expect("a listed source file is readable");
            let Ok(program) = parse(&source) else {
                continue;
            };
            checked += 1;

            let rendered = formatter::program(&program, &source).text;
            let before = blank_line_separations(&source);
            let after = blank_line_separations(&rendered);
            if before != after {
                failures.push(format!(
                    "{}: written with {before} blank-line separations, rendered with {after}",
                    path.display()
                ));
            }
            if rendered.contains("\n\n\n") {
                failures.push(format!("{}: rendered a run of blank lines", path.display()));
            }
        }

        assert!(checked > 0, "the corpus scan found no parseable sources");
        assert!(
            failures.is_empty(),
            "{} of {checked} corpus files lost their layout:\n{}",
            failures.len(),
            failures.join("\n")
        );
    });
}

#[test]
fn test_blank_lines_between_enum_and_struct_members_survive_a_render() {
    let source = "\
enum Shape
    Circle(float)

    Square(float)

    fn area() float
        return 1.0

    private static fn unit() Shape
        return Shape.Circle(1.0)

struct Point
    x int

    y int

    fn norm() int
        return self.x

gpu let weights = [1.0, 2.0]

gpu var outputs = [0.0, 0.0]
";
    assert_eq!(assert_render_is_a_fixed_point(source), source);
}

/// The ends of the 128-bit ranges are written as themselves: `u128::MAX` lies
/// above anything an `i128` holds, and the magnitude of `i128::MIN` does too.
#[test]
fn test_128_bit_extremes_keep_their_spelling() {
    for (ty, spelling) in [
        ("u128", "340282366920938463463374607431768211455"),
        ("i128", "-170141183460469231731687303715884105728"),
    ] {
        let source = format!("fn main()\n    let value {ty} = {spelling}\n");
        let rendered = assert_render_is_a_fixed_point(&source);
        assert!(
            rendered.contains(spelling),
            "the spelling `{spelling}` was replaced, got:\n{rendered}"
        );
    }
}

#[test]
fn test_type_sets_render_as_written() {
    let source = "public type Real is f32 or float\n\nfn sq<T is f32 or float>(x T) T\n    return x * x\n\nfn twice(x Real) Real\n    return x + x\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert!(
        rendered.contains("public type Real is f32 or float"),
        "got: {rendered}"
    );
    assert!(
        rendered.contains("fn sq<T is f32 or float>(x T) T"),
        "got: {rendered}"
    );
    assert!(
        rendered.contains("fn twice(x Real) Real"),
        "got: {rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_a_bounded_type_parameter_renders_its_bound() {
    let rendered = assert_render_is_a_fixed_point("fn sq<T extends int>(x T) T\n    return x\n");
    assert!(
        rendered.contains("fn sq<T extends int>(x T) T"),
        "got: {rendered}"
    );
}

/// Render `source`, which is already canonical, and assert it comes back
/// byte for byte: a comment must stay on the line it was written on.
fn assert_renders_as_written(source: &str) {
    let program = parse(source).expect("the fixture parses");
    let rendered = formatter::program(&program, source).text;
    assert_eq!(
        rendered, source,
        "the render moved something\n--- rendered ---\n{rendered}\n--- written ---\n{source}"
    );
}

#[test]
fn test_a_comment_beside_a_function_header_stays_on_that_line() {
    assert_renders_as_written(
        "fn helper(a int) int // the header\n    let b = a + 1\n    return b\n",
    );
}

#[test]
fn test_a_comment_beside_a_loop_header_stays_on_that_line() {
    assert_renders_as_written(
        "fn main()\n    var total = 0\n    for x in 0..3 // each step\n        total += x\n    while total > 0 // count down\n        total -= 1\n",
    );
}

#[test]
fn test_a_comment_beside_a_branch_header_stays_on_that_line() {
    assert_renders_as_written(
        "fn sign(n int) int\n    if n > 0 // positive\n        return 1\n    else // the rest\n        return 0\n",
    );
}

#[test]
fn test_a_comment_beside_a_match_arm_header_stays_on_that_line() {
    assert_renders_as_written(
        "fn pick(n int) int\n    match n\n        0 // nothing\n            return 1\n        _\n            return n\n",
    );
}

#[test]
fn test_a_comment_beside_a_lambda_header_stays_on_that_line() {
    assert_renders_as_written(
        "fn main()\n    let g = fn(v int) int // doubles\n        let w = v * 2\n        return w\n",
    );
}

#[test]
fn test_a_header_comment_and_a_statement_comment_each_keep_their_line() {
    assert_renders_as_written(
        "fn helper(a int) int // the header\n    let b = a + 1 // the step\n    return b\n",
    );
}

#[test]
fn test_a_comment_beside_a_declaration_header_stays_on_that_line() {
    for source in [
        "class Box // a box\n    var v int\n\n    fn init(v int) // builds it\n        self.v = v\n",
        "struct Point // a point\n    x int\n    y int\n",
        "enum Choice // the choices\n    First\n    Second\n",
        "trait Shape // a shape\n    fn area() float\n",
    ] {
        assert_renders_as_written(source);
    }
}

#[test]
fn test_a_comment_beside_a_struct_field_stays_on_that_line() {
    assert_renders_as_written("struct Point\n    x int // across\n    y int // down\n");
}

#[test]
fn test_a_comment_above_a_struct_field_stays_above_it() {
    assert_renders_as_written(
        "struct Point\n    /// How far across.\n    x int\n    // down from the top\n    y int\n",
    );
}

#[test]
fn test_a_comment_beside_an_enum_variant_stays_on_that_line() {
    assert_renders_as_written("enum Choice\n    First // the first\n    Second\n");
}

#[test]
fn test_a_comment_above_an_enum_variant_stays_above_it() {
    assert_renders_as_written(
        "enum Choice\n    /// The first.\n    First\n    /// The second.\n    Second(int)\n",
    );
}

#[test]
fn test_member_comments_keep_their_places_beside_methods() {
    assert_renders_as_written(
        "struct Point // a point\n    x int // across\n\n    // the length\n    fn size() int\n        return 1\n",
    );
}

/// A comment written at the outer level after a body belongs to what follows
/// the body, and stays at the indentation it was written at.
#[test]
fn test_a_comment_after_a_function_body_stays_at_the_outer_level() {
    assert_renders_as_written(
        "fn a() int\n    return 1\n\n/// Doc for b.\nfn b() int\n    return 2\n",
    );
}

#[test]
fn test_a_comment_between_two_methods_stays_at_the_member_level() {
    assert_renders_as_written(
        "class A\n    var v int\n\n    fn f() int\n        self.v = 1\n        return 0\n\n    // Properties\n\n    /// Doc.\n    fn get() int\n        return self.v\n",
    );
}

/// The comments below a body's last statement that are indented with the
/// body stay with it; the ones written at the outer level move on.
#[test]
fn test_a_body_keeps_its_own_tail_comment_and_passes_on_the_outer_one() {
    assert_renders_as_written(
        "fn a() int\n    return 1\n    // tail of a\n\n// above b\nfn b() int\n    return 2\n",
    );
}

#[test]
fn test_several_bounds_render_joined_with_and() {
    let source = "public type Key implements Comparable and Hashable\n\nfn pick<T implements Comparable and Hashable and Named, U>(x T, y U) T\n    return x\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert!(
        rendered.contains("public type Key implements Comparable and Hashable"),
        "got: {rendered}"
    );
    assert!(
        rendered.contains("fn pick<T implements Comparable and Hashable and Named, U>(x T, y U) T"),
        "got: {rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_a_bound_list_written_with_extra_spaces_renders_canonically() {
    let source = "fn f<T   implements  A  and  B>(x T) T\n    return x\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert!(
        rendered.contains("fn f<T implements A and B>(x T) T"),
        "got: {rendered}"
    );
    assert_ast_survives(source);
}

#[test]
fn test_an_if_let_renders_as_written() {
    assert_renders_as_written(
        "fn first_or_zero(value int?) int\n    if let Some(inner) = value\n        return inner\n    0\n",
    );
    assert_ast_survives("fn first_or_zero(value int?) int\n    if let Some(inner) = value\n        return inner\n    0\n");
}

#[test]
fn test_an_if_let_with_an_else_renders_as_written() {
    assert_renders_as_written(
        "fn describe(value int?) String\n    if let Some(inner) = value\n        return f\"{inner}\"\n    else\n        return \"none\"\n",
    );
}

#[test]
fn test_an_if_var_renders_as_written() {
    assert_renders_as_written(
        "fn bump(value int?) int\n    if var Some(inner) = value\n        inner += 1\n        return inner\n    0\n",
    );
}

#[test]
fn test_a_while_let_renders_as_written() {
    assert_renders_as_written(
        "fn main()\n    var remaining int? = Some(3)\n    while let Some(count) = remaining\n        println(f\"{count}\")\n        remaining = Some(count - 1) if count > 1 else None\n",
    );
}

#[test]
fn test_nested_let_conditions_render_as_written() {
    assert_renders_as_written(
        "fn main()\n    var queue = [Some(1), None]\n    while let Some(head) = queue.pop()\n        if let Some(value) = head\n            println(f\"{value}\")\n        else\n            println(\"gap\")\n",
    );
}

#[test]
fn test_a_let_condition_with_an_inline_body_stays_inline() {
    let source =
        "fn first_or_zero(value int?) int\n    if let Some(inner) = value: return inner\n    0\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert_eq!(
        rendered, source,
        "an inline body is layout the author chose"
    );
    let source = "fn drain(items [int]) int\n    var total = 0\n    var rest = items\n    while let Some(x) = rest.pop(): total += x\n    total\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert_eq!(
        rendered, source,
        "an inline body is layout the author chose"
    );
}

#[test]
fn test_let_conditions_keep_the_comments_written_beside_them() {
    assert_renders_as_written(
        "fn main()\n    var remaining int? = Some(3)\n    // drain it\n    while let Some(count) = remaining // each one\n        remaining = None\n    if let Some(v) = remaining // left over\n        println(f\"{v}\")\n",
    );
}

#[test]
fn test_let_conditions_round_trip_as_a_fixed_point() {
    let source = "fn main()\n    var remaining int? = Some(3)\n    while let Some(count) = remaining\n        if let Some(again) = remaining\n            remaining = None\n        else\n            remaining = Some(count)\n";
    let rendered = assert_render_is_a_fixed_point(source);
    assert_eq!(rendered, source, "each let condition keeps its spelling");
    assert_ast_survives(source);
}

#[test]
fn test_a_hexadecimal_literal_with_the_top_bit_set_keeps_its_spelling() {
    assert_renders_as_written("fn top_bit() u64\n    0x8000000000000000\n");
    assert_renders_as_written("fn all_bits() u64\n    0xffffffffffffffff\n");
    assert_renders_as_written("fn basis() u64\n    0xcbf29ce484222325\n");
}

#[test]
fn test_a_binary_or_octal_literal_with_the_top_bit_set_keeps_its_spelling() {
    assert_renders_as_written(
        "fn top_bit() u64\n    0b1000000000000000000000000000000000000000000000000000000000000000\n",
    );
    assert_renders_as_written("fn top_bit() u64\n    0o1000000000000000000000\n");
    assert_renders_as_written("fn all_bits() u64\n    0xFFFF_FFFF_FFFF_FFFF\n");
}

#[test]
fn test_an_if_let_chained_with_else_if_renders_as_written() {
    assert_renders_as_written(
        "fn f(value int?, n int) int\n    if let Some(inner) = value\n        return inner\n    else if n > 0\n        return n\n    0\n",
    );
    assert_renders_as_written(
        "fn f(value int?, other int?) int\n    if let Some(inner) = value\n        return inner\n    else if let Some(o) = other\n        return o\n    else\n        return 1\n    0\n",
    );
}

#[test]
fn test_an_if_chained_with_else_if_let_renders_as_written() {
    assert_renders_as_written(
        "fn f(n int, other int?) int\n    if n > 0\n        return n\n    else if let Some(o) = other\n        return o\n    0\n",
    );
}

/// Callees taking a function at each argument position, shared by the
/// block-bodied-closure fixtures below.
const CLOSURE_CALLEES: &str = "fn only(f fn(int) int) int\n    f(1)\n\nfn first(f fn(int) int, k int) int\n    f(k)\n\nfn middle(a int, f fn(int) int, k int) int\n    f(a + k)\n\nfn last(k int, f fn(int) int) int\n    f(k)\n\nfn wrap(v int) int\n    v\n\n";

/// A closure whose body needs a statement, written at `call`'s argument
/// position and closed on its own line at the call's indent.
fn block_closure_argument(call: &str) -> String {
    format!("{CLOSURE_CALLEES}fn main()\n    let x = {call}\n    let y = x\n")
}

#[test]
fn test_a_block_bodied_closure_as_the_only_argument_renders_as_written() {
    let source = block_closure_argument(
        "only(fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    )",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_as_the_first_argument_renders_as_written() {
    let source = block_closure_argument(
        "first(fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    , 5)",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_as_a_middle_argument_renders_as_written() {
    let source = block_closure_argument(
        "middle(1, fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    , 5)",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_as_the_last_argument_renders_as_written() {
    let source = block_closure_argument(
        "last(5, fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    )",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_in_a_nested_call_renders_as_written() {
    let source = block_closure_argument(
        "wrap(only(fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    ))",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_comment_closing_a_block_bodied_closure_argument_does_not_swallow_the_closer() {
    // Written after the comment on the body's last line, the `)` would become
    // part of the comment and the call would lose its closer.
    let source = block_closure_argument(
        "only(fn(n int) int\n        let doubled = n * 2\n        doubled + 1 // the answer\n    )",
    );
    assert_renders_as_written(&source);
    assert_render_is_a_fixed_point(&source);
}

#[test]
fn test_a_block_bodied_closure_as_a_named_argument_renders_as_written() {
    let source = block_closure_argument(
        "only(f: fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    )",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_inside_a_block_bodied_closure_argument_renders_as_written() {
    let source = block_closure_argument(
        "only(fn(n int) int\n        let inner = only(fn(m int) int\n            let k = m + n\n            k\n        )\n        inner + n\n    )",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_in_a_tuple_renders_as_written() {
    let source = block_closure_argument(
        "(fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    , 5)",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_block_bodied_closure_in_a_list_argument_renders_as_written() {
    let source = block_closure_argument(
        "wrap([fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    ].length())",
    );
    assert_renders_as_written(&source);
    assert_ast_survives(&source);
}

#[test]
fn test_a_colon_block_closure_argument_renders_without_the_colon() {
    // The colon form and the bare signature are one closure, so the render
    // drops the colon in an argument list as it does in a `let`.
    let with_colon = block_closure_argument(
        "middle(1, fn(n int) int:\n        let doubled = n * 2\n        doubled + 1\n    , 5)",
    );
    let canonical = block_closure_argument(
        "middle(1, fn(n int) int\n        let doubled = n * 2\n        doubled + 1\n    , 5)",
    );
    let program = parse(&with_colon).expect("the fixture parses");
    assert_eq!(formatter::program(&program, &with_colon).text, canonical);
    assert_renders_as_written(&canonical);
}
