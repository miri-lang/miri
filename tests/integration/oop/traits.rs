// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::*;

// ── Basic trait definition & implementation ───────────────────────────────────

#[test]
fn test_trait_basic_definition_and_implementation() {
    // A class implements a trait and the method is callable on a concrete instance.
    assert_runs_with_output(
        r#"

trait Greetable
    fn greet()

class Person implements Greetable
    fn greet()
        println("hello")

fn main()
    let p = Person()
    p.greet()
    "#,
        "hello",
    );
}

#[test]
fn test_trait_method_with_return_value() {
    // Trait method returns a value; concrete class provides the implementation.
    assert_runs_with_output(
        r#"

trait Named
    fn name() String

class Cat implements Named
    fn name() String
        "Whiskers"

fn main()
    let c = Cat()
    println(c.name())
    "#,
        "Whiskers",
    );
}

#[test]
fn test_trait_method_with_parameters() {
    // Trait method takes parameters; the implementing class must match the signature.
    assert_runs_with_output(
        r#"

trait Adder
    fn add(a int, b int) int

class Calc implements Adder
    fn add(a int, b int) int
        a + b

fn main()
    let c = Calc()
    println(f"{c.add(3, 4)}")
    "#,
        "7",
    );
}

// ── Default (concrete) methods in traits ─────────────────────────────────────

#[test]
fn test_trait_default_method_used_when_not_overridden() {
    // A trait method that has a body provides a default implementation.
    // A class that does not override it must inherit the default.
    // Fix: when resolving a method call on a class, also walk its `implements`
    // list and check for a concrete (non-abstract) method in the trait body.
    assert_runs_with_output(
        r#"

trait Printable
    fn print()
        println("default print")

class Widget implements Printable

fn main()
    let w = Widget()
    w.print()
    "#,
        "default print",
    );
}

#[test]
fn test_trait_default_method_overridden_by_class() {
    // When the class provides its own implementation it must take precedence.
    assert_runs_with_output(
        r#"

trait Printable
    fn print()
        println("default")

class Fancy implements Printable
    fn print()
        println("fancy")

fn main()
    let f = Fancy()
    f.print()
    "#,
        "fancy",
    );
}

#[test]
fn test_trait_default_method_inherited_from_parent_trait() {
    // Default method defined on parent trait is accessible when implementing child trait.
    assert_runs_with_output(
        r#"
trait BaseTrait
    fn base_default()
        println("base default")

trait ChildTrait extends BaseTrait

class Receiver implements ChildTrait

fn main()
    let r = Receiver()
    r.base_default()
    "#,
        "base default",
    );
}

#[test]
fn test_trait_default_method_inherited_through_base_class() {
    // Subclass inherits default trait method implemented by base class.
    assert_runs_with_output(
        r#"
trait Greetable
    fn greet()
        println("hello from trait")

class Base implements Greetable

class Derived extends Base

fn main()
    let d = Derived()
    d.greet()
    "#,
        "hello from trait",
    );
}

#[test]
fn test_multiple_traits_one_with_default_method() {
    // Class implements two traits, one required abstract method and one with a default method.
    assert_runs_with_output(
        r#"
trait AbstractTrait
    fn required()

trait DefaultTrait
    fn default_action()
        println("default action")

class Component implements AbstractTrait, DefaultTrait
    fn required()
        println("required action")

fn main()
    let c = Component()
    c.required()
    c.default_action()
    "#,
        "required action\ndefault action",
    );
}

// ── Multiple trait implementation ─────────────────────────────────────────────

#[test]
fn test_class_implements_two_traits() {
    // A class may implement multiple traits; all methods must be reachable.
    assert_runs_with_output(
        r#"

trait Runnable
    fn run()

trait Flyable
    fn fly()

class SuperHero implements Runnable, Flyable
    fn run()
        println("running")
    fn fly()
        println("flying")

fn main()
    let s = SuperHero()
    s.run()
    s.fly()
    "#,
        "running\nflying",
    );
}

#[test]
fn test_class_extends_and_implements_trait() {
    // A class can both extend a base class AND implement a trait.
    assert_runs_with_output(
        r#"

class Animal
    fn breathe()
        println("breathing")

trait Swimmer
    fn swim()

class Fish extends Animal implements Swimmer
    fn swim()
        println("swimming")

fn main()
    let f = Fish()
    f.breathe()
    f.swim()
    "#,
        "breathing\nswimming",
    );
}

// ── Trait inheritance ─────────────────────────────────────────────────────────

#[test]
fn test_child_trait_inherits_parent_trait_methods() {
    // `trait B extends A` — a class implementing B must also provide A's methods.
    assert_runs_with_output(
        r#"

trait Shape
    fn area() int

trait ColoredShape extends Shape
    fn color() String

class RedSquare implements ColoredShape
    fn area() int
        9
    fn color() String
        "red"

fn main()
    let s = RedSquare()
    println(f"{s.area()}")
    println(s.color())
    "#,
        "9\nred",
    );
}

#[test]
fn test_trait_chain_three_levels() {
    // Three-level trait chain: C extends B extends A.
    // Class implementing C must provide all methods from the entire chain.
    assert_runs_with_output(
        r#"

trait A
    fn a()

trait B extends A
    fn b()

trait C extends B
    fn c()

class Impl implements C
    fn a()
        println("a")
    fn b()
        println("b")
    fn c()
        println("c")

fn main()
    let x = Impl()
    x.a()
    x.b()
    x.c()
    "#,
        "a\nb\nc",
    );
}

// ── Trait as variable / parameter type (polymorphic dispatch) ─────────────────
//
// Virtual dispatch through a trait-typed variable is supported via trait vtables.
// `class_needs_vtable` in `context.rs` checks both abstract ancestor chains and
// trait implementation (`implements`) lists to ensure proper vtable layout and dynamic dispatch.

#[test]
fn test_trait_typed_variable_dispatches_correctly() {
    // `let x Greetable = Greeter()` — method call on a trait-typed variable must
    // dispatch to the concrete implementation at runtime (needs trait vtable).
    assert_runs_with_output(
        r#"

trait Greetable
    fn greet()

class Greeter implements Greetable
    fn greet()
        println("hi")

fn main()
    let x Greetable = Greeter()
    x.greet()
    "#,
        "hi",
    );
}

#[test]
fn test_trait_typed_variable_two_implementations() {
    // Two different concrete types behind a shared trait-typed variable.
    assert_runs_with_output(
        r#"

trait Speaker
    fn speak()

class Dog implements Speaker
    fn speak()
        println("woof")

class Cat implements Speaker
    fn speak()
        println("meow")

fn main()
    let a Speaker = Dog()
    let b Speaker = Cat()
    a.speak()
    b.speak()
    "#,
        "woof\nmeow",
    );
}

#[test]
fn test_function_accepting_trait_parameter() {
    // A function whose parameter type is a trait — concrete object passed in.
    assert_runs_with_output(
        r#"

trait Describable
    fn describe() String

class Tree implements Describable
    fn describe() String
        "oak"

fn print_description(d Describable)
    println(d.describe())

fn main()
    let t = Tree()
    print_description(t)
    "#,
        "oak",
    );
}

// ── Error cases ───────────────────────────────────────────────────────────────

#[test]
fn test_missing_required_trait_method_is_error() {
    // Class declares `implements` but does not provide the required method.
    assert_compiler_error(
        r#"
trait Runnable
    fn run()

class Lazy implements Runnable
    "#,
        "must implement method",
    );
}

#[test]
fn test_trait_method_signature_mismatch_is_error() {
    // Implementing method has wrong return type.
    assert_compiler_error(
        r#"
trait Counter
    fn count() int

class BadCounter implements Counter
    fn count() String
        "oops"
    "#,
        "does not match trait",
    );
}

#[test]
fn test_trait_method_wrong_parameter_count_is_error() {
    // Implementing method has too many parameters.
    assert_compiler_error(
        r#"
trait Adder
    fn add(a int, b int) int

class BadAdder implements Adder
    fn add(a int, b int, c int) int
        a + b + c
    "#,
        "does not match trait",
    );
}

#[test]
fn test_implementing_undefined_trait_is_error() {
    // Referencing a trait that was never defined must be a compile error.
    assert_compiler_error(
        r#"
class Phantom implements NonExistentTrait
    "#,
        "not defined",
    );
}

#[test]
fn test_missing_parent_trait_method_is_error() {
    // Class implements a child trait but omits a method from the parent trait.
    assert_compiler_error(
        r#"
trait Base
    fn base()

trait Extended extends Base
    fn extended()

class Partial implements Extended
    fn extended()
        // forgot fn base()
    "#,
        "must implement method",
    );
}

#[test]
fn test_trait_cannot_be_instantiated_directly() {
    // Traits are not concrete types — instantiating them directly must fail.
    assert_compiler_error(
        r#"
trait Abstract
    fn doIt()

fn main()
    let x = Abstract()
    "#,
        // The error can be about "not a class", "cannot instantiate", or similar.
        "Abstract",
    );
}

// ── Self type in traits ───────────────────────────────────────────────────────

#[test]
fn test_trait_method_uses_self_type() {
    // A trait method that accepts `Self` as a parameter — the implementing class
    // must provide the method with its own type in place of `Self`.
    // Note: `Equatable` is a built-in stdlib trait name; use `SameAs` to avoid
    // the "already defined" clash.
    assert_runs_with_output(
        r#"

trait SameAs
    fn same(other Self) bool

class Point implements SameAs
    var x int
    var y int
    fn same(other Point) bool
        self.x == other.x

fn main()
    let a = Point(x: 3, y: 0)
    let b = Point(x: 3, y: 1)
    let c = Point(x: 5, y: 0)
    println(f"{a.same(b)}")
    println(f"{a.same(c)}")
    "#,
        "true\nfalse",
    );
}

// ── Strict generic-substitution check on `implements Trait<X>` ─────────────────

#[test]
fn test_implements_trait_with_wrong_generic_return_type_is_error() {
    // A class declares `implements Container<String>` but its `get` returns int.
    // The trait method `get() T` after substitution requires `String`, so this
    // must fail at the implements clause.
    assert_compiler_error(
        r#"
trait Container<T>
    fn get() T

class Bad implements Container<String>
    fn get() int
        return 0
    "#,
        "does not match trait",
    );
}

#[test]
fn test_implements_trait_with_wrong_generic_param_type_is_error() {
    // Trait param has type T; after substitution, T = String, so the class
    // must accept String, not int.
    assert_compiler_error(
        r#"
trait Sink<T>
    fn put(value T)

class Bad implements Sink<String>
    fn put(value int)
        return
    "#,
        "does not match trait",
    );
}

#[test]
fn test_implements_trait_with_matching_generic_substitution_passes() {
    // Sanity check: after substitution, the signatures line up.
    assert_runs_with_output(
        r#"

trait Container<T>
    fn get() T

class Box implements Container<int>
    fn get() int
        return 42

fn main()
    let b = Box()
    println(f"{b.get()}")
    "#,
        "42",
    );
}

#[test]
fn test_parent_trait_generic_substitution_propagates() {
    // When `class C implements Child<int>` and `Child<T> extends Parent<T>`, the
    // parent trait's method signatures must also see `T = int`. A class method
    // whose param/return type matches Parent<int> compiles; mismatches fail.
    assert_runs_with_output(
        r#"

trait Parent<T>
    fn parent_method() T

trait Child<T> extends Parent<T>
    fn child_method() T

class Holder implements Child<int>
    fn parent_method() int
        return 7
    fn child_method() int
        return 11

fn main()
    let h = Holder()
    println(f"{h.parent_method()}")
    println(f"{h.child_method()}")
    "#,
        "7\n11",
    );
}

#[test]
fn test_parent_trait_generic_substitution_rejects_mismatch() {
    // `Child<String> extends Parent<String>`. The class returns `int` from
    // `parent_method`, which should be rejected once Parent.T is substituted.
    assert_compiler_error(
        r#"
trait Parent<T>
    fn parent_method() T

trait Child<T> extends Parent<T>
    fn child_method() T

class Bad implements Child<String>
    fn parent_method() int
        return 0
    fn child_method() String
        return "x"
    "#,
        "does not match trait",
    );
}

// ── Nested generic args in `implements` / `extends` clauses ───────────────────

#[test]
fn test_implements_trait_with_nested_generic_arg_matches() {
    // `implements Indexed<List<int>>` requires `element_at(i int) List<int>`;
    // the trait arg's inner type (`int`) must be preserved through resolution.
    assert_runs_with_output(
        r#"
use system.collections.list

class Box implements Indexed<List<int>>
    fn length() int
        return 1
    fn element_at(index int) List<int>
        return List([10, 20, 30])

fn main()
    let b = Box()
    let xs = b.element_at(0)
    println(f"{xs.length()}")
    "#,
        "3",
    );
}

#[test]
fn test_implements_trait_with_nested_generic_arg_rejects_mismatch() {
    // Same shape as above, but the class returns `List<String>` where the
    // trait substitution requires `List<int>`. Must be rejected.
    assert_compiler_error(
        r#"
use system.collections.list

class Bad implements Indexed<List<int>>
    fn length() int
        return 1
    fn element_at(index int) List<String>
        return List(["x"])
    "#,
        "does not match trait",
    );
}

#[test]
fn test_implements_trait_with_nested_class_generic_arg_resolves() {
    // `class Box<T> implements Indexed<List<T>>`: the class's own generic
    // parameter `T` appears inside a nested type in the trait arg. The class's
    // generics must be in scope when the implements clause is resolved, so
    // `T` resolves as a Generic rather than failing with "Unknown type: T".
    assert_type_checks(
        r#"
use system.collections.list

class Box<T> implements Indexed<List<T>>
    fn length() int
        return 0
    fn element_at(index int) List<T>
        return List<T>()
    "#,
    );
}

#[test]
fn test_generic_class_with_implements_emits_vtable() {
    // Instantiating a generic class that implements a trait must link.
    // Previously the vtable generator skipped generic classes
    // (`cd.generics.is_none()` guard), leaving `__vtable_Box` undefined and
    // breaking the linker. The vtable is now emitted once per class — its
    // method symbols are generic-opaque, so a single `__vtable_Box` serves
    // every `<T>` instantiation.
    assert_runs_with_output(
        r#"
use system.collections.list

class Box<T> implements Indexed<List<T>>
    fn length() int
        return 0
    fn element_at(index int) List<T>
        return List<T>()

fn main()
    let b = Box<int>()
    println(f"{b.length()}")
    "#,
        "0",
    );
}

#[test]
fn test_parent_trait_with_nested_generic_arg_propagates() {
    // `Child<List<int>> extends Parent<List<int>>`: the parent trait's
    // substitution must preserve the inner `int`.
    assert_compiler_error(
        r#"
use system.collections.list

trait Parent<T>
    fn parent_value() T

trait Child<T> extends Parent<T>
    fn child_value() T

class Bad implements Child<List<int>>
    fn parent_value() List<String>
        return List(["x"])
    fn child_value() List<int>
        return List([1])
    "#,
        "does not match trait",
    );
}

// ── out parameters on virtual / trait method calls ───────────────────────────

#[test]
fn test_trait_method_out_param_writeback_via_vtable() {
    // Virtual dispatch: receiver static type is a trait. The callee must write back
    // the scalar `out` arg through the caller's stack slot, mirroring direct Call.
    assert_runs_with_output(
        r#"

trait Counter
    fn inc(n out int)

class Tally implements Counter
    fn inc(n out int)
        n = n + 1

fn main()
    let c Counter = Tally()
    var n = 1
    c.inc(out n)
    println(f"{n}")
    "#,
        "2",
    );
}

#[test]
fn test_class_method_out_param_writeback_static_dispatch() {
    // Static dispatch: same ABI path through the concrete class symbol. Locks in that
    // the out argument mode flows through class-method dispatch, not just virtual.
    assert_runs_with_output(
        r#"

class Tally
    fn inc(n out int)
        n = n + 1

fn main()
    let c = Tally()
    var n = 7
    c.inc(out n)
    println(f"{n}")
    "#,
        "8",
    );
}

#[test]
fn test_class_method_out_param_rejects_immutable_arg() {
    // The type checker must fire `validate_out_parameter` for method calls too,
    // not only free functions. An immutable `let` bound passed to an `out` slot
    // is rejected at type-check time.
    assert_compiler_error(
        r#"
class Tally
    fn inc(n out int)
        n = n + 1

fn main()
    let c = Tally()
    let n = 1
    c.inc(out n)
    "#,
        "'out' parameter 'n' is handed 'n', but 'n' is immutable",
    );
}

#[test]
fn test_trait_method_out_modifier_mismatch_rejected() {
    // ABI safety: if the trait declares `out` but the impl drops it (or vice
    // versa), a vtable caller and callee would disagree on whether the param
    // is boxed in a stack slot. The type checker must reject this.
    assert_compiler_error(
        r#"
trait Counter
    fn inc(n out int)

class Tally implements Counter
    fn inc(n int)
        let _ = n
    "#,
        "does not match trait",
    );
}

#[test]
fn test_self_typed_param_reads_correct_fields_in_trait_class() {
    // A parameter declared `Self` must resolve to the concrete class before
    // codegen. A trait-implementing class carries a vtable pointer at offset 0,
    // so a field projection computed against an unresolved `Self` reads one slot
    // early and silently returns the vtable pointer instead of the first field.
    assert_runs_with_output(
        r#"
trait Sameable
    public fn same(other Self) bool

class Pair implements Sameable
    var a int
    var b int

    fn init(a int, b int)
        self.a = a
        self.b = b

    public fn same(other Self) bool
        return self.a == other.a and self.b == other.b

fn main()
    let x = Pair(a: 5, b: 7)
    let y = Pair(a: 5, b: 7)
    let z = Pair(a: 5, b: 9)
    println(f"{x.same(y)} {x.same(z)}")
    "#,
        "true false",
    );
}

#[test]
fn test_self_typed_param_field_values_match_concrete_spelling() {
    // `other Self` and `other Pair` must observe identical field values; the
    // two spellings differing is the silent-wrong-data signature of an
    // unresolved `Self` reaching field layout.
    assert_runs_with_output(
        r#"
trait Sameable
    public fn via_self(other Self) int

class Pair implements Sameable
    var a int

    fn init(a int)
        self.a = a

    public fn via_self(other Self) int
        return other.a

    public fn via_concrete(other Pair) int
        return other.a

fn main()
    let x = Pair(a: 1)
    let y = Pair(a: 42)
    println(f"{x.via_self(y)} {x.via_concrete(y)}")
    "#,
        "42 42",
    );
}

#[test]
fn test_self_typed_return_value_carries_class_layout() {
    // A `Self` return type resolves to the concrete class, so fields read off
    // the returned value land at the class's real offsets.
    assert_runs_with_output(
        r#"
trait Doubler
    public fn doubled() Self

class Counter implements Doubler
    var n int

    fn init(n int)
        self.n = n

    public fn doubled() Self
        return Counter(n: self.n * 2)

fn main()
    let c = Counter(n: 21)
    let d = c.doubled()
    println(f"{d.n}")
    "#,
        "42",
    );
}

#[test]
fn test_self_typed_local_declaration_resolves_to_class() {
    // The `Self` spelling must resolve wherever a declared type establishes a
    // local's layout, not only in parameter position.
    assert_runs_with_output(
        r#"
trait Sameable
    public fn same(other Self) bool

class Pair implements Sameable
    var a int

    fn init(a int)
        self.a = a

    public fn same(other Self) bool
        let alias Self = other
        return alias.a == self.a

fn main()
    let x = Pair(a: 5)
    let y = Pair(a: 5)
    let z = Pair(a: 6)
    println(f"{x.same(y)} {x.same(z)}")
    "#,
        "true false",
    );
}

#[test]
fn test_trait_method_declaring_self_is_implemented_with_or_without_it() {
    // A leading `self` names the receiver every method already has, so it does
    // not change the signature a class must match.
    assert_runs_with_output(
        r#"
trait Describe
    fn describe(self) String

class Cat implements Describe
    public fn describe() String
        return "cat"

class Dog implements Describe
    public fn describe(self) String
        return "dog"

fn main()
    let c = Cat()
    let d = Dog()
    println(f"{c.describe()} {d.describe()}")
    "#,
        "cat dog",
    );
}

#[test]
fn test_default_method_lambda_works_for_two_implementing_classes() {
    // The default body is lowered once per implementing class, so the lambda it
    // holds is emitted twice and the two copies must not claim one symbol.
    assert_runs_with_output(
        r#"
trait Named
    fn name(self) String
    fn loud(self) String
        let f = fn(s String) String: s.to_upper()
        return f(self.name())

class Cat implements Named
    fn name(self) String
        return "cat"

class Dog implements Named
    fn name(self) String
        return "dog"

fn main()
    println(Cat().loud())
    println(Dog().loud())
    "#,
        "CAT\nDOG",
    );
}

#[test]
fn test_default_method_function_reference_works_for_two_implementing_classes() {
    // A function reference in a default body lowers a forwarding thunk, which is
    // emitted once per implementing class as well.
    assert_runs_with_output(
        r#"
fn shout(s String) String
    return s.to_upper()

trait Named
    fn name(self) String
    fn loud(self) String
        let f = shout
        return f(self.name())

class Cat implements Named
    fn name(self) String
        return "cat"

class Dog implements Named
    fn name(self) String
        return "dog"

fn main()
    println(Cat().loud())
    println(Dog().loud())
    "#,
        "CAT\nDOG",
    );
}

/// A struct holds data only, so it implements no trait, whichever way it is
/// declared and whatever the trait asks of it.
#[test]
fn test_a_struct_implementing_a_trait_is_refused() {
    for (declaration, refusal) in [
        (
            "type Z implements Named",
            "'Z' cannot implement trait 'Named': a type declared with 'type' is a struct",
        ),
        (
            "struct Z implements Named\n    v int",
            "Struct 'Z' cannot implement trait 'Named': a struct holds data only",
        ),
    ] {
        assert_compiler_error(
            &format!(
                r#"
trait Named
    fn name() String
        return "n"

{declaration}

fn main()
    println("x")
"#
            ),
            refusal,
        );
    }
}

#[test]
fn test_a_struct_implementing_a_trait_is_told_to_be_a_class() {
    assert_compiler_error(
        r#"
trait Tagged
    fn tag() String
        return "t"

struct Z implements Tagged
    v int

fn main()
    let z = Z(v: 1)
"#,
        "make 'Z' a class to implement 'Tagged'",
    );
}

#[test]
fn test_a_struct_stored_at_a_trait_type_is_told_to_be_a_class() {
    assert_compiler_error(
        r#"
trait Tagged
    fn tag() int
        return 1

struct Res
    id int

fn show(t Tagged)
    println(f"{t.tag()}")

fn main()
    show(Res(id: 2))
"#,
        "a struct holds data only and implements no trait; make 'Res' a class implementing \
         'Tagged' to hold it as one",
    );
}

#[test]
fn test_a_class_overrides_a_trait_default_taking_a_function_of_its_parameter() {
    // The override is the method a direct call and a call through the trait
    // both reach.
    assert_runs_with_output(
        r#"
trait Sorter<T>
    fn by(_f fn(T, T) int) int: 0

class Holder<T> implements Sorter<T>
    var x T

    fn by(f fn(T, T) int) int: f(self.x, self.x) + 1

fn ask(s Sorter<int>) int: s.by(fn(a int, b int) int: a - b)

fn main()
    let h = Holder<int>(x: 3)
    println(f"{h.by(fn(a int, b int) int: a - b)} {ask(h)}")
"#,
        "1 1",
    );
}

#[test]
fn test_an_override_taking_a_function_of_other_types_does_not_match_the_trait() {
    assert_compiler_error(
        r#"
trait Sorter<T>
    fn by(_f fn(T, T) int) int: 0

class Holder<T> implements Sorter<T>
    var x T

    fn by(_f fn(T, T) bool) int: 1

fn main()
    let h = Holder<int>(x: 3)
    println(f"{h.x}")
"#,
        "Method 'by' in class 'Holder' does not match trait 'Sorter' signature",
    );
}

/// A trait `Shaped<T>` whose one default takes `param` and gives `ret`, and a
/// class overriding it with `override_param` and `override_ret`. A result of
/// `int` is answered by `0`; any other is a function of `T`, answered by the
/// identity.
fn override_program(param: &str, ret: &str, override_param: &str, override_ret: &str) -> String {
    let answer = |ret: &str| if ret == "int" { "0" } else { "fn(v T) T: v" };
    let (default_answer, override_answer) = (answer(ret), answer(override_ret));
    format!(
        r#"
use system.collections.list

trait Shaped<T>
    fn shape(_f {param}) {ret}: {default_answer}

class Holder<T> implements Shaped<T>
    var x T

    fn shape(_f {override_param}) {override_ret}: {override_answer}

fn main()
    let h = Holder<int>(x: 3)
    println(f"{{h.x}}")
"#
    )
}

#[test]
fn test_overrides_taking_functions_of_nested_parameter_types_match_the_trait() {
    for (param, ret) in [
        ("fn(List<T>) int", "int"),
        ("fn(T?) T", "int"),
        ("fn(fn(T) int) int", "int"),
        ("fn((T, T)) int", "int"),
        ("[fn(T) int]", "int"),
        ("int", "fn(T) T"),
    ] {
        assert_runs_with_output(&override_program(param, ret, param, ret), "3");
    }
}

#[test]
fn test_overrides_whose_function_types_differ_inside_do_not_match_the_trait() {
    for (param, override_param) in [
        ("fn(T, T) int", "fn(T) int"),
        ("fn(T) int", "fn(T) bool"),
        ("fn(List<T>) int", "fn(List<int>) int"),
        ("fn(fn(T) int) int", "fn(fn(T) bool) int"),
    ] {
        assert_compiler_error(
            &override_program(param, "int", override_param, "int"),
            "Method 'shape' in class 'Holder' does not match trait 'Shaped' signature",
        );
    }
}
