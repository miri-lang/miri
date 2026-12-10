# Lexer

The `lexer` module is responsible for the first phase of the Miri compilation process: **Translating raw source code into a stream of tokens.**

## Overview

The Lexer scans the input string character by character (or using regular expressions for complex tokens) and groups them into meaningful `Token`s. These tokens abstract away whitespace (except for indentation) and comments, providing the Parser with a clean, structured stream of data.

Miri's Lexer is **indentation-sensitive**. It emits `Indent` and `Dedent` tokens to reflect block structures, similar to Python.

## Architecture

-   **Token Types (`Token`)**: Defines the unified enum of all valid language tokens (keywords, identifiers, literals, operators, punctuation, indentation). Some token variants carry data (e.g., `String`, `Integer`, `Float`, `Identifier`).
-   **Token Stream (`TokenStream`)**: The core iterator that processes the source string and yields `(Token, Span)` pairs. It handles state transitions, particularly for tracking indentation levels.
-   **Spans (`Span`)**: Every generated token is associated with a `Span` (start and end byte offsets) indicating exactly where it originated in the source file. This is crucial for precise error reporting.
-   **Regex Integration**: Miri supports regular expression literals. The lexer contains specialized logic to correctly parse regex patterns without confusing `/` with the division operator.
-   **Escapes (`escape.rs`)**: One table of the escapes a string literal may hold, read by both stages: the lexer refuses a quoted string or an f-string text part at its first unknown escape (`MER_LEX_014`, spanning the backslash and the character after it), and the parser's `unescape_string` reads the character each escape stands for. Regex literals keep their own escapes.
-   **F-Strings**: The lexer natively processes formatted strings (`f"..."`), emitting interpolation tokens that the parser can assemble. Between them those tokens span the whole literal, delimiters included: the first carries the opening `f"` and the last the closing quote, so a caller mapping a token range back onto the file finds no byte of the literal outside it. An interpolation that ends in a format spec (`{x:.2f}`) emits a `FormatSpec` token after the expression's tokens, holding the text after its last `:` outside brackets and string literals; the colons of an inline `if c: a else: b`, and a `:` followed by whitespace, stay part of the expression.

## Design Principles

1.  **Zero-Allocation (where possible)**: The lexer minimizes heap allocations. Tokens like identifiers use references (`&str`) to the underlying source string when lifetime constraints allow, or are stored efficiently.
2.  **Stateful Indentation**: The lexer maintains an internal stack of indentation widths to correctly emit `Dedent` tokens when block levels decrease, even if multiple levels drop at once.
    The indentation of the first line of code is the source's margin, not a block: a file indented as a whole lexes exactly as it would from column zero, and a later line shallower than the margin is an `IndentationMismatch`. Whitespace after the last line is not a line and opens no block.
    Inside a bracket pair a newline is whitespace, except where a line ends an anonymous function's signature inside parentheses: the indented lines below are then the function's block, with or without a colon after the signature (`apply(fn(n int) int:` or `apply(fn(n int) int`). `signature.rs` decides that from the signature itself — the parameter list a `fn` opened, then an optional return type and an optional colon — so a named argument's or an inline `if`'s colon at the end of a line opens no block. A block opened inside a bracket ends its last statement with `ExpressionStatementEnd` before its `Dedent`, the same shape a block has outside every bracket.
3.  **Error Resilience**: Lexical errors (like invalid characters) are tracked, but the lexer attempts to recover and continue tokenizing so that the compiler can report multiple errors in a single run.
4.  **Resumable**: `resume_at(offset)` restarts lexing at a byte offset, dropping the indentation stack, the open brackets, the signature being read, the buffered comments and any half-read formatted string. The parser calls it to pick up at a top-level declaration after a syntax fault, which is what lets one parse report faults in several declarations; clearing the bracket stack is what keeps a declaration that left a `(` open from swallowing the rest of the file. Spans stay absolute, so a diagnostic reported after a resume names the same byte a single-pass parse would have.
