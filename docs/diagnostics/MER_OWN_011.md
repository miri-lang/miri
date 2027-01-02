## Rule

A binding a `match` arm's pattern reads out of the matched value borrows that value's payload: the matched place keeps it alive. Assigning the matched place, or a place containing it, handing either to an `out` parameter, or calling on either a method that writes its receiver replaces the value and releases the payload the binding reads. A closure written as an argument makes its writes while the call runs, so they count as the call's: `Some(x): run(fn(): b.clear(), x)` is refused. So the change ends every payload binding read out of what it writes, and a later use of one whose type reaches a `drop` hook is refused: it would read a released resource, or need a second holder of it whose hook runs out of program order. A use before the write is accepted, and so is a write to a place beside the matched one, such as a sibling field. A binding of a plain value shares the old payload and keeps reading it.

A binding written `var`, such as `cur` in `Some(var cur)` or `a` in `Some((var a, var b))`, names a payload slot itself rather than reading it, so a change to the matched value ends it whatever its type: every later use of `cur` is refused, a read or a write through it, and so is handing it to the call that makes the change, unless the call is handed a number or a `bool` read out of it, which it gets as a copy. Each `var` binding is a slot of its own, so a write through one (`a = 3`) ends neither its siblings (`b`) nor anything else its arm bound. The matched value changes in four ways, and each ends its slots:

- **A write** to the matched value replaces the payload the slot names:

  ```miri
  match s
      Shape.Circle(var r)
          s = Shape.Rect(5, 6)
          r = 2              // refused: `s` was written
  ```

- **A move** of the matched value hands the payload to another owner, which may already have released it (a resource enum has one owner):

  ```miri
  match s
      Slot.Held(var t)
          var moved = s
          t = Token(id: 2)   // refused: `s` was moved
  ```

- **A closure** made after a write or a move captures the slot where it is made, so the capture is a use there:

  ```miri
  match o
      Some(var r)
          o = None
          let f = fn() String: r   // refused: `o` was written
  ```

- **A loop alias**: a `for` loop's element binding and the element it names are one place spelled two ways, so a write through either ends the slots matched out of the other:

  ```miri
  for x in ls
      match x
          Label.Named(var s)
              ls[0] = Label.Blank
              s = "x"        // refused: `ls[0]` wrote `x`
  ```

Each message names its own cause: the write, the move, or the call that made it.

## Messages

- `` `{binding}` is used after {write} writes `{matched}`, the value its arm matched: the write releases the resource `{binding}` reads ``
- `` `{binding}` is handed to {call}, which writes `{matched}`, the value its arm matched: the write releases the resource `{binding}` reads while the call holds it ``
- `` `{binding}` is used after {write} writes `{matched}`, the value its arm matched: `{binding}` names that value's payload, which the write replaces ``
- `` `{binding}` is handed to {call}, which writes `{matched}`, the value its arm matched: `{binding}` names that value's payload, which the write replaces while the call holds it ``
- `` `{binding}` is used after {consumption} moves `{matched}`, the value its arm matched: `{binding}` names that value's payload, which now belongs to another owner ``

## Help

- `` use `{binding}` before {write}, or write `{matched}` after the match ``
- `` read what the call needs from `{binding}` before it, or write `{matched}` after the match ``

## Before

```miri
class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

enum Pack
    Two(Token, Token)
    Empty
    fn drop(self)
        println("pack dropped")
    fn clear(self)
        self = Pack.Empty

fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            p.clear()
            println(f"{a.id}")
        Pack.Empty: println("none")
    p.drop()
```

## After

```miri
class Token
    public var id int
    fn drop(self)
        println(f"released {self.id}")

enum Pack
    Two(Token, Token)
    Empty
    fn drop(self)
        println("pack dropped")
    fn clear(self)
        self = Pack.Empty

fn main()
    var p = Pack.Two(Token(id: 1), Token(id: 2))
    match p
        Pack.Two(a, _)
            println(f"{a.id}")
            p.clear()
        Pack.Empty: println("none")
    p.drop()
```

## Reference

[Ownership and Resource Management](../reference/ownership.md)
