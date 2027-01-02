# Grammar changelog

Records every change to `docs/grammar.peg`.

## How this file is enforced

- `docs/grammar.peg` carries exactly one `# version:` line, and this file must hold
  a matching `## Version <n>` entry.
- Each entry records a content hash of the grammar text. A test recomputes it, so
  **any** edit to the grammar fails the build until the author either bumps the
  version with a new entry or restates the hash here as a deliberate
  non-breaking change.
- The version increments only on an intentional breaking change.
- What the hash cannot decide is whether a change is *semantically* breaking for a
  downstream consumer. That is a human judgement; the hash only guarantees no
  grammar edit passes unnoticed.

## Version 14

**Content Hash**: `bdf14c8b819a2b7d82f5994f140bbd98`

A named argument may be marked `out` after its name. `argument` takes its
optional `IDENT COLON` before either of its forms, `OUT expression` or
`expression`, so `bump(count: out k)` parses as `bump(out k)` does. The mark
does not stand before the name: `bump(out count: k)` is rejected, as it was.
The change only widens what parses: every program version 13 accepts is
accepted alike, though a consumer holding version 13 rejects the new form.

## Version 13

**Content Hash**: `8f51423f08e56663a2e44d65b2e62692`

A function type declares an `out` parameter. `fn_type_parameter` takes an
`OUT?` after the parameter's name, as `parameter` does, or alone before the
type where the type names no parameter: `fn(n out int)` and `fn(out int)`. This
only widens what parses: in no program version 12 accepts does `out` stand in a
function type, though a consumer holding version 12 rejects the new forms.

`parameter` no longer takes an `OUT?` before the name, which the compiler
refuses. This narrows what parses: version 12 accepts `fn f(out n int)` and
this version does not, though no program the compiler accepts is rejected.

## Version 12

**Content Hash**: `b4320c53517d664b68f5a1c608fc235f`

`assign_operator` takes `ASSIGN_BITWISE_AND` (`&=`), `ASSIGN_BITWISE_OR`
(`|=`) and `ASSIGN_BITWISE_XOR` (`^=`), the compound forms of `&`, `|` and
`^`, as `ASSIGN_ADD` is of `+`. The lexer reads each as one token, longest
match first, so `x ^= 1` is no longer `x`, `^` and `=`. The change only widens
what parses: in no program version 11 accepts does `=` directly follow `&`,
`|` or `^` outside a string, so every one is accepted alike, though a consumer
holding version 11 rejects the new forms.

## Version 11

**Content Hash**: `7c8c183e5e7ad44c3e93943146dace16`

A block-valued `if` may follow `return`, and a postfix conditional's `else` may
take an indented block. `return_statement` takes `RETURN` and an `if_statement`
or `unless_statement` before its general form, so `return if c` with its
branches indented below returns that value; without a block below, `return if
c` is still a guarded `return`. The new `guarded_end` ends a binding, a return
or an expression statement either at a guard whose `else` takes an indented
`block`, as in `let v = 3 if c else` with the block below, or at a `guard?` and
`STMT_END` as before. No `STMT_END` follows the block's `DEDENT`. A consumer
holding version 10 rejects programs the compiler accepts, so this is a breaking
change for anything caching the rules.

## Version 10

**Content Hash**: `1923a5646c06c4b2bfa56d5b6e36303a`

`var name` may stand wherever a pattern reaches a payload slot, not only as the
one argument of a variant: `place_pattern` takes a variant or a tuple whose
elements are patterns (`pattern_tuple`), each a `place_pattern` or the general
`expression`, so `Some((var a, b))`, `Shape.Rect(var w, var h)` and
`Some(Shape.Circle(var r))` parse. The type checker accepts `var` only in the
payload of `Some` and in the elements of a tuple it holds, and refuses the
other forms with a diagnostic rather than a parse error. The change only widens
what parses: every program version 9 accepts is accepted alike, so it breaks no
consumer's existing programs, though a consumer holding version 9 rejects the
new forms.

## Version 9

**Content Hash**: `373d47b778773e58308ad9f78c9d6913`

A pattern may name a place with `var`: `place_pattern` takes `var name`, and
a variant whose one argument is `var name` (`Some(var cur)`), before the
general `expression`. `Some(var cur)` matched against a writable optional binds
`cur` to its payload in place, so a write through `cur` lands in the matched
value; the type checker refuses `var` anywhere else. A consumer holding version
8 rejects programs the compiler accepts, so this is a breaking change for
anything caching the rules.

## Version 8

**Content Hash**: `c2ebbefaceadf8ab41a7932f3182d046`

An assignment whose value is a block-valued expression ends at that block, as a
binding's already did: `expression_statement` takes `assignment_target
assign_operator block_valued_expression` before its general form, so `v = if c`
with its branches indented below can be followed by the next statement. No
`STMT_END` follows the block's `DEDENT`, so version 7 refused every statement
after such an assignment, which the compiler accepts. A consumer holding
version 7 rejects programs the compiler accepts, so this is a breaking change
for anything caching the rules.

Restated without a version bump: the indentation notes now say the stack
starts at the first line of code's column rather than at column 0, and that
whitespace after the last line opens nothing. No rule changed. `statement`
never had a bare indented block as an alternative; the compiler now refuses a
line indented under one that opens no block, which this grammar already did.

## Version 7

**Content Hash**: `6c8cd808783011b410121251c1048690`

Adds parameter guards. A parameter may follow its type with a guard,
`parameter_guard`: one of `>`, `>=`, `<`, `<=`, `in`, `not` or `not in`, then an
expression (`fn half(n int > 0)`, `fn pick(c String in valid)`), which the
compiler already accepted. The standard library now declares its lengths and
counts this way (`resize(length int >= 0, value T)`). A consumer holding version
6 rejects programs the compiler accepts, so this is a breaking change for
anything caching the rules.

Restated without a version bump: the `STRING` terminal names its nine escapes
and says any other escape is refused. The compiler used to keep an unknown
escape as text and now refuses it. Every program the compiler accepts, a
consumer holding this version still accepts, so the change is not breaking.

## Version 6

**Content Hash**: `e905c389db5d543ec279fc3259434db1`

Adds aliases inside a selective import. `use_group` now reads `use_group_item`s,
each a name optionally followed by `as` and a new name (`use system.math.{sqrt as root}`),
which the compiler already accepted. A consumer holding version 5 rejects programs
the compiler accepts, so this is a breaking change for anything caching the rules.

## Version 5

**Content Hash**: `197365d0de774ae6a538e90e21e07b15`

Adds bound lists. `bound_list` reads one type or several joined by `and`
(`Comparable and Hashable`): a type parameter must meet every bound in it. It is
written after `extends`, `implements` or `includes` in a type parameter
(`<T implements Comparable and Hashable>`), and after `implements` or `includes`
in a `type` declaration. A `type` declaration still names one type after
`extends`, since a type has one parent. A comma keeps separating type parameters
and the declarations of one `type` statement. A consumer holding version 4
rejects programs the compiler accepts, so this is a breaking change for anything
caching the rules.

## Version 4

**Content Hash**: `cbd3907ea784158d76d656bc4e7757cb`

Adds format specs to f-string interpolations. `interpolation` reads an
expression and, optionally, a `FORMAT_SPEC`: the text after the
interpolation's last `:` outside brackets and string literals, as in
`f"{x:.2f}"`. A consumer holding version 3 rejects programs the compiler
accepts, so this is a breaking change for anything caching the rules.

The spec's own grammar, `[[fill]align][0][width][.precision][type]`, is read by
the type checker rather than the parser, which sees it as one terminal.

## Version 3

**Content Hash**: `2aef17d2153f1e603ba5eeebc8df6dc8`

Adds type sets and corrects the two rules that described how a type is declared
and how a type parameter is bounded. A consumer holding version 2 rejects
programs the compiler accepts, so this is a breaking change for anything caching
the rules.

**Type sets.** `type_set` reads one type or several joined by `or`
(`f32 or float`). It is written in two places only: as the target of
`type Name is ...`, and after `is` in a type parameter (`<T is f32 or float>`).
Elsewhere `or` after a type is not part of it.

**`type_declaration`** now reads `is` before its target, or one of `extends`,
`implements` and `includes` — version 2 wrote `=`, which the parser has never
accepted.

**`generic_parameter`** now reads its bound after `is`, `extends`,
`implements` or `includes` — version 2 admitted a `:` bound the parser has never
accepted, and only `extends` of the four keywords.

## Version 2

**Content Hash**: `9d929602eadc40bc37a6f8e60072b0c2`

Corrects the rules for the two constructs whose colon read only a same-line
body, and three rules that described `match` inaccurately. A consumer holding
version 1 rejects programs the compiler accepts, so this is a breaking change for
anything caching the rules.

**A colon may open an indented block.** `body` now reads
`COLON (block / statement) / block`: the body may sit on the same line as the
colon or indented on the lines below. That is what `if`, `unless`, `while`,
`until`, `for`, `forall`, `forever`, `do`, the `else` clause and a `gpu frame`
block have always accepted through this rule — version 1 admitted only the
same-line form. `anonymous_function` gains the same alternative, and keeps its
own rule rather than folding into `body` because its inline form takes an
expression where `body` takes a statement.

The parser had the same gap in exactly those two places: a match arm and an
anonymous function each rejected `header:` followed by a block. Both now accept
it, so the rules and the parser agree.

**A function with a block body is block-valued.** `block_valued_expression`
gains `block_bodied_function`, because a binding whose right-hand side ends in a
block consumes no trailing `STMT_END` — the same reason `match` and `if` are
listed there. Only the block spellings appear in that rule; an inline
`fn(x int) int: x + 1` is an ordinary expression and stays one.

**The match rules described a shape the parser never read:**

- Alternative patterns in one branch are separated by `PIPE`, not `COMMA`.
- A branch may carry a guard, spelled `IF expression`. `UNLESS` is not accepted
  here, though it is accepted as a postfix statement guard.
- An inline match — `match e: p: v, p: v` — had no rule at all. `COMMA` separates
  whole branches in that form, which is where version 1's comma belonged.

The grammar covers 112 rules. Both differential gates run against the accept and
reject corpora, and the accept corpus gains a program exercising every
combination of header and body placement for both constructs.

## Version 1

**Content Hash**: `049892a031335427572d71d01edae0cb`

First publication. The grammar is token-level: it is written over the terminal
names the lexer produces rather than over source characters, because Miri's block
structure is carried by `INDENT`, `DEDENT` and `STMT_END` tokens that the lexer
synthesises from indentation, which no character-level PEG can express. The
lexical appendix in the grammar file documents each terminal's pattern and the
indentation algorithm, so a consumer can rebuild the token stream.

Validated by a two-sided differential gate against the recursive-descent parser:
both must accept every file in the accept corpus, and both must reject every
fixture in the reject corpus. The grammar covers 110 rules.

Known over-approximations are listed in the grammar file's preamble. The grammar
accepts token sequences the compiler rejects; it is sound for validation and for
grammar-constrained decoding, and is not a substitute for the compiler.

Breaking changes remain allowed while the language is still moving, and each one
is recorded here with a new version entry. Check the version before caching.
