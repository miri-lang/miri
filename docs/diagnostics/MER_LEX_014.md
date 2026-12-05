## Rule

A backslash in a string literal starts an escape, and a string knows nine of
them: `\n` (newline), `\t` (tab), `\r` (carriage return), `\\` (a backslash),
`\0` (the zero character), `\'` and `\"` (a quote), and `\{` and `\}` (a brace
an f-string would otherwise read as an interpolation). A backslash followed by
any other character is refused where it is written, so `"a\qb"` never becomes
the four characters `a\qb` that the author did not mean.

To put a backslash itself in a string, escape it: `"a\\qb"`. There is no
code-point escape such as `\u{301}` or `\x41`; build that character with
`String.from_code_point(n)`, which returns `String?`. A regex literal (`re"\d+"`)
keeps its own escapes, which belong to the pattern.

## Messages

- `'\{escape}' is not an escape sequence`

## Help

- `A string knows the escapes {known}. Write '\\{escape}' for a backslash followed by '{escape}'.`
- `A string knows the escapes {known}. Write '\\{escape}' for a backslash followed by '{escape}'. There is no code-point escape: build the character with 'String.from_code_point(n)', which returns 'String?'.`

## Before

```miri
use system.io

fn main()
    let path = "C:\games\saves"
    println(path)
```

## After

```miri
use system.io

fn main()
    let path = "C:\\games\\saves"
    println(path)
```

## Reference

[Lexer](../reference/lexer.md)
