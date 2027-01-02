## Rule

The parser encountered a token that was not expected at this position. A specific token was required to parse the current construct (e.g. an identifier after `fn`, a colon after a type annotation), but a different token was found instead. This is a family code covering dozens of specific parse contexts where the wrong token appears.

Some constructs that fail here are unambiguous syntax from another language.
Where the failing token names one, the diagnostic carries help naming the Miri
spelling, and a repair when the rewrite is textual.

| Written | Miri | Repair |
|---|---|---|
| `let x: int = 5` | `let x int = 5` | `colon-annotation` |
| `fn main() -> int` | `fn main() int` | `arrow-return-type` |
| `let mut x = 5` | `var x = 5` | `let-mut-to-var` |
| `println!("hi")` | `println("hi")` | `println-bang` |
| `return null` | `return None` | `null-to-none` |
| `if x { … }` | `if x:` or an indented body | — |
| `elif` | `else if` | — |
| `impl Foo` | methods inside the class body | — |

The last three change the shape of the code rather than its text, so they carry
help but no repair: writing them would mean inventing code the author has not
written.

A line that opens a block (`if`, `else`, `while`, `for`, a block lambda, …)
with nothing after its `:` and nothing indented below it is refused at the end
of that line. Written at the header's own level, the next line is not its body:
it runs after it, and a loop with nothing to run never ends. A body that does
nothing is written `: ()`. Only a function declaration may leave its body out.

The word `out` stands before the value a call marks. In a named argument that
is after the name: `bump(count: out k)`. Written before the name,
`bump(out count: k)`, it is refused here, and the message shows the spelling.

## Messages

- `Expected {expected}, but found {actual}`
- `This line opens a block, but no body follows it`

## Before

```miri
fn main)
    println("Hello")
```

## After

```miri
fn main()
    println("Hello")
```

## Reference

[Parser](../reference/parser.md)
