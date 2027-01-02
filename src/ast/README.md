# Abstract Syntax Tree (AST)

The `ast` module defines the structural representation of parsed Miri code. It is the core data structure produced by the Parser and consumed by the Type Checker and MIR lowering phases.

## Overview

Unlike the linear stream of tokens produced by the Lexer, the AST forms a tree that explicitly represents the grammatical structure of the program. It captures the relationships between expressions, statements, and declarations.

## Architecture

-   **Expressions (`Expression`)**: Nodes representing computations that produce values, such as binary operations (`a + b`), function calls (`foo()`), literals (`42`), and memory access (`x[0]`).
-   **Statements (`Statement`)**: Nodes representing actions that do not explicitly yield a value in Miri, such as variable declarations (`let x = 10`), assignments (`x = 20`), and loops (`while x < 10: ...`).
-   **Declarations (`Declaration`)**: Top-level constructs that introduce new entities into the program, such as functions (`fn`), classes (`class`), enums (`enum`), and structs (`struct`).
-   **Types (`TypeExpression`)**: Syntactic representations of types as written by the programmer (e.g., `int`, `[String]`, `Map<K, V>`).

## Shared analyses

A few walks over the tree answer questions both the type checker and MIR
lowering ask, and live here so neither stage imports the other:
`captures.rs` (the outer names a closure or loop body uses), `gpu_writes.rs`
(the names a parallel-loop body writes, with a buffer element handed to an
`out` parameter counted as a write; which arguments a call hands `out` is
asked of the type checker's record, `OutArgumentQuery`), `gpu_frame_passes.rs`
(the ordered steps a `gpu frame` block runs, its passes and its exchanges of
two buffers, each repeat expanded to the count its bounds fold to, read through
the type checker's answer) and `loop_exits.rs` (whether a loop is endless: its condition never stops it and
no `break` of its own leaves it, so only a `return` does).

## Type arguments

A type's arguments are `TypeArgument`s (`type_arguments.rs`): each is a type,
with the nullable mark it was written with, or a value generic's value (the
`4` of `Array<int, 4>`). A value is an integer, a name — a constant's, or a
value parameter's in a generic body — or arithmetic over them; no other
expression can stand where a type argument is written, and the parser refuses
one there. An integer past the signed 128-bit range is kept as written
(`ValueArg::OutOfRange`) so the type checker refuses it where it is written,
as it does an oversized literal in an expression. Substitution and the type checker's folding leave only integers for
the stages past it. `argument_type` gives the type an argument names, or
nothing when it names a value, `argument_value` the integer a folded value
holds, and `unresolved_type_argument` finds a value written where a type is
required, which `Body::validate` refuses. A closure type's parameters and
return are still written as expressions. `make audit` refuses an AST
expression or factory import under `src/codegen`.

## Rendering back to source

`formatter/` renders an AST back to canonical Miri source, and `doc_comments.rs`
recovers the comments the lexer discards so an outline can show them.

The rendering is canonical rather than faithful: it is derived from the tree, so
the author's spacing and indentation are normalized away. A whole-program
rendering keeps the comments and one blank line wherever the author left one or
more, and every spelling the tree does not keep — a number's, and a collection
type's (`List<T>` or `[T]`) — is read back from the source. A conditional with
an `else` is written on one line, `a if c else b`, unless it is the whole value
of a lone binding or of an assignment and either a branch holds statements or
the line would pass 100 characters; then it takes the block form, `if c` with
each branch indented below. Its contract is that rendering is a
fixed point — text rendered from a tree parses back to a tree that renders to
the same text — which is what lets a tool read a declaration and later anchor an
edit against the bytes it read. `tests/ast/formatter.rs` holds that invariant
against every `.mi` file in the repository.

Rendering records spans as it goes, so each declaration comes with the byte range
it occupies **in the rendered text**, not in the file the tree was parsed from.

## Design Principles

1.  **Immutability**: AST nodes are mutated only by the single post-parse `normalize` pass (which rewrites collection `TypeKind` variants into `TypeKind::Custom`, and expands each destructuring binding, `let (a, b) = pair`, into a binding of the tuple followed by a binding of each part, `destructure.rs`); thereafter they are treated as immutable. The formatter reads the tree the parser built, before that pass, so it renders a destructuring binding as written. Passes like the Type Checker attach metadata (like inferred types) to a separate context rather than mutating the AST directly.
2.  **Span Tracking**: Every AST node contains an associated `Span` from the Lexer. This allows any downstream phase (Type Checker, MIR) to map errors directly back to the original source code location.
3.  **Strict Tree Structure**: The AST enforces the grammatical rules of Miri. Invalid syntactic constructs (e.g., placing a declaration inside an expression) are impossible to represent in the AST.
