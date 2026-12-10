## Rule

An indentation level does not match any enclosing block. The lexer tracks indentation depth when entering (`Indent` token) and exiting (`Dedent` token) code blocks, and requires that all `Dedent` operations align with a previously seen indentation level. An outdent to a level that was never introduced is a mismatch. So is a line indented deeper than the line above it when that line opens no block (`n + 1`, or a word such as `loop` that is not a keyword): the deeper line would otherwise run as an ordinary statement of the enclosing body, and is refused at its first token instead.

## Messages

- `Indentation Mismatch`

## Help

- `Ensure the indentation level matches the surrounding code block.`

## Before

```miri
fn factorial(n int) int
    if n <= 1
        return 1
      return n * factorial(n - 1)
```

## After

```miri
fn factorial(n int) int
    if n <= 1
        return 1
    return n * factorial(n - 1)
```

## Reference

[Lexer](../reference/lexer.md)
