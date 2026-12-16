## Rule

Every field of a class is set before the instance is used. A field starts at the initializer it declares (`var count int = 0`), and an optional field with none starts at `None`. Every other field has no value until the program assigns one: on every path through `init`, or, in a class with no `init`, as an argument of the constructor call. `super.init(...)` sets the fields the parent classes declare.

Until every field is set, `init` can only assign and read the fields of `self`: calling a method of the instance, passing `self` on, or capturing it in a function value could read a field that has no value. For the same reason a class sets its own fields before `super.init(...)` when the parent's `init` uses `self` whole, because the parent may call a method the class overrides.

## Messages

- `` 'init' can end without setting {fields} ``
- `` 'init' returns here without setting {fields} ``
- `` 'init' reads, before setting it, {fields} ``
- `` 'self' is used here before 'init' has set {fields} ``
- `` 'super.init' may call a method of '{class}' before 'init' has set {fields} ``
- `` '{class}' inherits its 'init' from '{parent}', which does not set {fields} ``
- `` This call of '{class}' passes no value for {fields} ``

## Help

- `` write {assignments} on every path through 'init', or give the field a starting value where it is declared ``

## Before

```miri
use system.io

class Account
    var owner String
    var balance int

    fn init(owner String)
        self.owner = owner

fn main()
    let account = Account("Ada")
    println(f"{account.owner}: {account.balance}")
```

## After

```miri
use system.io

class Account
    var owner String
    var balance int

    fn init(owner String)
        self.owner = owner
        self.balance = 0

fn main()
    let account = Account("Ada")
    println(f"{account.owner}: {account.balance}")
```

## Reference

[Type Checker](../reference/types.md)
