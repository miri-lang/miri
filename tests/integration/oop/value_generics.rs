// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

// Value-generic user classes: a `class C<T, Size>` with an `Array<T, Size>`
// field threads both the type parameter and the value-generic `Size` slot
// into constructor field-type checking (`validate_class_field_args`). The
// element width and the fixed size must both match the literal argument.

use super::utils::*;

#[test]
fn value_generic_class_accepts_matching_field_literal() {
    assert_runs_with_output(
        "
use system.collections.array

class Wrap<T, Size>
    var data Array<T, Size>

    public fn length() int: self.data.length()

let w = Wrap<int, 3>(data: [10, 20, 30])
println(f\"{w.length()}\")
",
        "3",
    );
}

#[test]
fn value_generic_class_rejects_layout_incompatible_element_width() {
    // `d` is a value with `float` (F64) storage, so it does not narrow the way
    // a literal would. Binding it to an `Array<f32, 3>` field would put an
    // 8-byte-stride buffer beneath a 4-byte-stride reader. The field-type check
    // refuses it.
    assert_compiler_error(
        "
use system.collections.array

class Wrap<T, Size>
    var data Array<T, Size>

let d Array<float,3> = [1.5, 2.5, 3.5]
let w = Wrap<f32, 3>(data: d)
",
        "Type mismatch for field 'data'",
    );
}

#[test]
fn value_generic_class_rejects_size_mismatch_with_literal() {
    // `[1, 2, 3]` is `Array<int, 3>`. `Wrap<int, 4>` declares the field as
    // `Array<int, 4>`, so the value-generic `Size` slot carries the
    // constraint into constructor type-checking.
    assert_compiler_error(
        "
use system.collections.array

class Wrap<T, Size>
    var data Array<T, Size>

let w = Wrap<int, 4>(data: [1, 2, 3])
",
        "Type mismatch for field 'data'",
    );
}

/// A class that declares a value parameter alongside a type parameter still
/// has to release a managed field. The value argument is a literal rather than
/// a type, and naming the instantiation's drop thunk means accounting for that
/// — otherwise the shared thunk answers instead, and that one skips a field
/// still written at a parameter.
#[test]
fn a_value_generic_class_releases_a_bare_parameter_field() {
    assert_heap_guard_output(
        r#"
class Buf<T, Size>
    var tag T

fn main()
    var b = Buf<String, 2>(tag: "x" + "y")
    println(f"{b.tag}")
"#,
        "xy",
    );
}

#[test]
fn a_value_generic_class_releases_a_managed_field_beside_a_sized_array() {
    assert_heap_guard_output(
        r#"
class Buf<T, Size>
    var items Array<T, Size>
    var tag T

fn main()
    var b = Buf<String, 2>(items: ["a" + "b", "c" + "d"], tag: "x" + "y")
    println(f"{b.tag}")
"#,
        "xy",
    );
}

#[test]
fn a_value_generic_class_releases_its_fields_in_either_order() {
    assert_heap_guard_output(
        r#"
class Buf<T, Size>
    var tag T
    var items Array<T, Size>

fn main()
    var b = Buf<String, 2>(tag: "x" + "y", items: ["a" + "b", "c" + "d"])
    println(f"{b.tag}")
"#,
        "xy",
    );
}

/// The value parameter is declared first, so anything that pairs arguments to
/// parameters by position has to stay right when the one it cannot resolve
/// comes before the one it can.
#[test]
fn a_value_parameter_declared_first_still_leaves_the_type_parameter_bound() {
    assert_heap_guard_output(
        r#"
class Buf<Size, T>
    var tag T

fn main()
    var b = Buf<2, String>(tag: "x" + "y")
    println(f"{b.tag}")
"#,
        "xy",
    );
}

#[test]
fn a_value_generic_class_at_a_scalar_argument_stays_balanced() {
    assert_heap_guard_output(
        r#"
class Buf<T, Size>
    var items Array<T, Size>
    var tag T

fn main()
    var b = Buf<int, 2>(items: [1, 2], tag: 3)
    println(f"{b.tag}")
"#,
        "3",
    );
}

#[test]
fn a_three_parameter_mix_releases_the_managed_field_after_the_value() {
    assert_heap_guard_output(
        r#"
class Buf<T, Size, U>
    var items Array<T, Size>
    var extra U

fn main()
    var b = Buf<int, 2, String>(items: [1, 2], extra: "x" + "y")
    println(f"{b.extra}")
"#,
        "xy",
    );
}

#[test]
fn two_instantiations_of_one_value_generic_class_each_release_their_own_field() {
    assert_heap_guard_output(
        r#"
class Buf<T, Size>
    var tag T

fn main()
    var a = Buf<String, 2>(tag: "x" + "y")
    var b = Buf<String, 3>(tag: "z" + "w")
    println(f"{a.tag} {b.tag}")
"#,
        "xy zw",
    );
}

/// A class naming its own type in a signature works for a purely type-generic
/// class, and a value parameter must not change that.
///
/// The sizes on both sides are the same here deliberately: nothing yet
/// compares the value a size generic carries, so a mismatched pair is accepted
/// and would make this assert the wrong thing. The parameter stands for
/// a value, so naming the class at its own parameters puts it in a type
/// position, and the marker it is carried through substitution as must never
/// reach the reader.
#[test]
fn a_value_generic_class_names_its_own_type_written_out() {
    assert_runs_with_output(
        r#"
use system.collections.array

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first_of(other Wrap<T, Size>) T
        return other.data[0]

fn main()
    let w = Wrap<int, 3>([1, 2, 3])
    let v = Wrap<int, 3>([5, 6, 7])
    println(f"{w.first_of(v)}")
"#,
        "5",
    );
}

/// Two sizes of one value-generic class are two types. The signature says the
/// argument is the receiver's own type, so a smaller one is refused rather
/// than read at an index only the receiver's size admits.
#[test]
fn a_value_generic_class_of_another_size_is_refused_as_its_own_type() {
    assert_compiler_error(
        r#"
use system.collections.array

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first_of(other Wrap<T, Size>) T
        return other.data[0]

fn main()
    let w = Wrap<int, 3>([1, 2, 3])
    let v = Wrap<int, 2>([5, 6])
    println(f"{w.first_of(v)}")
"#,
        "expected Wrap<int, 3>, got Wrap<int, 2>",
    );
}

/// A size written as a named constant is the value it denotes.
#[test]
fn a_value_generic_size_named_by_a_constant_matches_its_literal() {
    assert_runs_with_output(
        r#"
use system.collections.array

const N = 3

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first_of(other Wrap<T, Size>) T
        return other.data[0]

fn main()
    let w = Wrap<int, N>([1, 2, 3])
    let v = Wrap<int, 3>([5, 6, 7])
    println(f"{w.first_of(v)}")
"#,
        "5",
    );
}

#[test]
fn a_value_generic_class_names_its_own_type_as_self() {
    assert_runs_with_output(
        r#"
use system.collections.array

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first_of(other Self) T
        return other.data[0]

fn main()
    let w = Wrap<int, 3>([1, 2, 3])
    let v = Wrap<int, 3>([5, 6, 7])
    println(f"{w.first_of(v)}")
"#,
        "5",
    );
}

#[test]
fn a_value_generic_class_names_its_own_type_bare() {
    assert_runs_with_output(
        r#"
use system.collections.array

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first_of(other Wrap) T
        return other.data[0]

fn main()
    let w = Wrap<int, 3>([1, 2, 3])
    let v = Wrap<int, 3>([5, 6, 7])
    println(f"{w.first_of(v)}")
"#,
        "5",
    );
}

/// A value-generic class with no self-typed member was never affected, and has
/// to stay that way.
#[test]
fn a_value_generic_class_without_a_self_typed_member_still_reads_its_field() {
    assert_runs_with_output(
        r#"
use system.collections.array

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first() T
        return self.data[0]

fn main()
    let w = Wrap<int, 3>([1, 2, 3])
    println(f"{w.first()}")
"#,
        "1",
    );
}

/// The same signature on a class with only type parameters, which is what the
/// value-generic spelling has to agree with.
#[test]
fn a_type_generic_class_names_its_own_type_the_same_way() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Holder<T>
    data List<T>

    fn init(data List<T>)
        self.data = data

    public fn first_of(other Holder<T>) T
        return other.data[0]

fn main()
    var one = List<int>()
    one.push(1)
    var two = List<int>()
    two.push(5)
    let w = Holder<int>(one)
    let v = Holder<int>(two)
    println(f"{w.first_of(v)}")
"#,
        "5",
    );
}

/// The marker a value generic travels as inside the substitution map names no
/// type anyone wrote. A diagnostic about such a type must show the value the
/// reader wrote, not the compiler's spelling for it.
#[test]
fn a_diagnostic_about_a_value_generic_type_shows_the_value_not_the_marker() {
    assert_compiler_error(
        r#"
use system.collections.array

class Wrap<T, Size>
    data Array<T, Size>

    fn init(data Array<T, Size>)
        self.data = data

    public fn first_of(other Wrap<T, Size>) T
        return other.data[0]

fn main()
    let w = Wrap<int, 3>([1, 2, 3])
    println(f"{w.first_of(7)}")
"#,
        "expected Wrap<int, 3>, got int",
    );
}

/// A value-generic class's own `init` is compiled per instantiation: the
/// argument crosses into a body typed at the instance's `T`, so a string is
/// stored as a string rather than through the body shared by every
/// instantiation.
#[test]
fn a_value_generic_class_init_stores_a_managed_argument_at_its_instantiation() {
    assert_heap_guard_output(
        r#"
use system.io

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let b = Buf<String, 2>("hi" + "x")
    println(b.get())
"#,
        "hix",
    );
}

/// A float handed to a value-generic class's `init` crosses the call at a
/// float's width, statically and behind a trait receiver alike.
#[test]
fn a_value_generic_class_init_stores_a_float_at_its_width() {
    assert_heap_guard_output(
        r#"
use system.io

trait Op<T>
    fn get() T

class W<T, Size> implements Op<T>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let w = W<float, 2>(3.5)
    println(f"{w.get()}")
    let o Op<float> = W<float, 2>(2.5)
    println(f"{o.get()}")
"#,
        "3.5\n2.5",
    );
}

/// An instance a value-generic class builds of itself at a fixed value inside
/// a method reached through a trait runs its own `init`. The instances are
/// held at their class types: a trait-typed binding releases none of its
/// instance's fields yet.
#[test]
fn a_value_generic_instance_built_inside_a_dispatched_method_runs_its_own_init() {
    assert_heap_guard_output(
        r#"
use system.io

trait Op
    fn depth(n int) int

class Wrap<T>
    v T
    fn init(v T)
        self.v = v

class Buf<T, Size> implements Op
    v T
    fn init(v T)
        self.v = v
    fn depth(n int) int
        if n == 0
            return 0
        let w = Wrap<T>(self.v)
        let a = Buf<T, 2>(w.v)
        return 1 + a.depth(n - 1)

fn run(o Op) int
    return o.depth(4)

fn main()
    let b = Buf<String, 1>("hi" + "x")
    println(f"{run(b)}")
"#,
        "4",
    );
}

/// A value argument built from a value known only while the program runs names
/// no instantiation, inside a generic body as at the top level: it is refused
/// where it is written.
#[test]
fn a_value_argument_over_a_runtime_value_inside_a_generic_body_is_refused() {
    assert_compiler_error(
        r#"
use system.io

fn seven() int
    return 7

trait Op<T>
    fn depth(n int) T

class Buf<T, Size> implements Op<T>
    v T
    fn init(v T)
        self.v = v
    fn depth(n int) T
        if n == 0
            return self.v
        let m = seven()
        let a Op<T> = Buf<T, Size + m>(self.v)
        return a.depth(n - 1)

fn main()
    let o Op<float> = Buf<float, 2>(3.25)
    println(f"{o.depth(1)}")
"#,
        "MER_TYP_076",
    );
}

/// The refusal names the runtime value, whatever the element type.
#[test]
fn a_value_argument_over_a_runtime_value_names_the_value() {
    assert_compiler_error(
        r#"
use system.io

fn seven() int
    return 7

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let m = seven()
    let p = Buf<String, 2 + m>("a" + "b")
    println(p.get())
"#,
        "`m` is not a compile-time constant",
    );
}

/// A top-level value argument over a runtime value is refused rather than
/// reaching code generation with no size.
#[test]
fn a_top_level_value_argument_over_a_runtime_value_is_refused() {
    assert_compiler_error(
        r#"
use system.io

fn seven() int
    return 7

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v

fn main()
    let m = seven()
    let p = Buf<float, 2 + m>(4.5)
    println(f"{p.get()}")
"#,
        "MER_TYP_076",
    );
}

/// The help a `let` named in a value argument is refused with.
const LET_OPERAND_HELP: &str = "a value argument reads integer literals, `const`s and the value parameters in scope, never a `let`; declare `n` with `const` instead of `let`";

/// An array's size is a compile-time value, which a `let` never is, whatever
/// its initializer: a literal, arithmetic over literals, or a `const`.
#[test]
fn an_array_sized_by_a_let_is_refused_with_the_const_repair() {
    for binding in ["let n = 4", "let n = 2 * 2", "let n = FOUR"] {
        let source = format!(
            "use system.collections.array\n\nconst FOUR = 4\n\nfn main()\n    {binding}\n    let xs = Array<int, n>()\n"
        );
        let refusal = assert_only_refusal(
            "MER_TYP_076",
            &source,
            "Array<int, n>",
            "`n` is not a compile-time constant, so the value argument of `Array` names no instantiation",
        );
        assert_eq!(refusal.help.as_deref(), Some(LET_OPERAND_HELP), "{binding}");
    }
}

/// The size of an array a declaration or a signature writes follows the same
/// rule as the size of one a constructor builds.
#[test]
fn a_written_array_type_sized_by_a_let_is_refused() {
    for (source, written) in [
        ("use system.collections.array\n\nlet n = 3\nlet xs Array<int, n> = [1, 2, 3]\n", "Array<int, n>"),
        ("use system.collections.array\n\nlet n = 3\nlet xs [int; n] = [1, 2, 3]\n", "[int; n]"),
        ("use system.collections.array\n\nlet n = 3\n\nfn total(xs Array<int, n>) int\n    return xs[0]\n\nlet three Array<int, 3> = [1, 2, 3]\nlet sum = total(three)\n", "Array<int, n>"),
    ] {
        let refusal = assert_only_refusal(
            "MER_TYP_076",
            source,
            written,
            "`n` is not a compile-time constant, so the value argument of `Array` names no instantiation",
        );
        assert_eq!(refusal.help.as_deref(), Some(LET_OPERAND_HELP), "{source}");
    }
}

/// A class's value argument follows the rule an array's size does.
#[test]
fn a_class_value_argument_naming_a_let_is_refused_with_the_const_repair() {
    let refusal = assert_refused_at(
        r#"
class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v

fn main()
    let n = 3
    let p = Buf<float, n + 1>(4.5)
"#,
        "MER_TYP_076",
        "Buf<float, n + 1>",
    );
    assert_eq!(
        refusal.message,
        "`n` is not a compile-time constant, so the value argument of `Buf` names no instantiation"
    );
    assert_eq!(refusal.help.as_deref(), Some(LET_OPERAND_HELP));
}

/// A `const` declared where the `let` was sizes the array.
#[test]
fn an_array_sized_by_a_local_const_runs() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.array

fn main()
    const n = 2 * 2
    let xs = Array<int, n>()
    println(f"{xs.length()}")
"#,
        "4",
    );
}

/// What the checker knows of a `let` still proves an index out of range: the
/// rule is about what a type may be written with, not what analysis reads.
#[test]
fn a_let_index_is_still_proven_out_of_range() {
    assert_compiler_error(
        r#"
use system.collections.array

fn main()
    let xs = Array<int, 4>()
    let i = 9
    let x = xs[i]
"#,
        "MER_TYP_040",
    );
}

/// A call is no more a compile-time constant than the binding holding its
/// result.
#[test]
fn a_value_argument_calling_a_function_is_refused() {
    assert_compiler_error(
        r#"
fn seven() int
    return 7

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v

fn main()
    let p = Buf<float, 1 + seven()>(4.5)
"#,
        "MER_TYP_076",
    );
}

/// A named `const`, a function's own `const` and a value parameter of the
/// enclosing class are all compile-time constants.
#[test]
fn a_value_argument_over_constants_and_value_parameters_runs() {
    assert_heap_guard_output(
        r#"
use system.io

const K = 3

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v
    fn grown() T
        let b = Buf<T, Size + K>(self.v)
        return b.get()

fn main()
    const n = 2
    let b = Buf<String, K + n>("a" + "b")
    println(b.grown())
    let f = Buf<float, 1 + K>(1.5)
    println(f"{f.grown()}")
"#,
        "ab\n1.5",
    );
}

/// A value argument counts something an instance holds, so it is at least
/// one: a zero is refused where it is written.
#[test]
fn a_zero_value_argument_is_refused() {
    assert_compiler_error(
        r#"
class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v

fn main()
    let _b = Buf<String, 0>("a" + "b")
"#,
        "MER_TYP_077",
    );
}

/// A negative value argument is refused like a zero.
#[test]
fn a_negative_value_argument_is_refused() {
    assert_compiler_error(
        r#"
class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v

fn main()
    let _b = Buf<String, -1>("a" + "b")
"#,
        "MER_TYP_077",
    );
}

/// A `const` that is zero is refused like the literal it stands for.
#[test]
fn a_value_argument_naming_a_zero_const_is_refused() {
    assert_compiler_error(
        r#"
const Z = 0

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v

fn main()
    let _b = Buf<String, Z>("a" + "b")
"#,
        "MER_TYP_077",
    );
}

/// The smallest value argument, one, builds and runs.
#[test]
fn a_value_argument_of_one_runs() {
    assert_heap_guard_output(
        r#"
use system.io

class Buf<T, Size>
    v T
    fn init(v T)
        self.v = v
    fn get() T
        return self.v
    fn smaller() T
        let b = Buf<T, Size - 1>(self.v)
        return b.get()

fn main()
    let b = Buf<String, 2>("a" + "b")
    println(b.smaller())
"#,
        "ab",
    );
}

#[test]
fn test_a_drop_hook_reads_the_size_of_the_instance_it_releases() {
    assert_runs_with_output(
        r#"
use system.io

class Tag<T, Size>
    var v int
    fn init(v int)
        self.v = v
    fn drop(self)
        println(f"drop {Size}")

fn make()
    let t = Tag<int, 2>(1)
    println(f"{t.v}")

fn main()
    make()
    let l = [Tag<int, 3>(1)]
    println(f"{l.length()}")
"#,
        "1\ndrop 2\n1\ndrop 3",
    );
}

#[test]
fn test_an_inherited_method_reads_the_size_of_the_instance_it_runs_on() {
    assert_runs_with_output(
        r#"
use system.io
use system.collections.set

trait Sizes<T, Size>
    fn hash() int
        return Size

abstract class Base<T, Size>
    fn size() int
        return Size

class Kid<T, Size> extends Base<T, Size> implements Sizes<T, Size>
    var v int
    fn init(v int)
        self.v = v
    fn equals(_other Kid<T, Size>) bool
        return Size == 5

fn main()
    println(f"{Kid<int, 7>(2).size()} {Kid<int, 6>(1).hash()}")
    var held = Set<Kid<int, 5>>()
    held.add(Kid<int, 5>(1))
    held.add(Kid<int, 5>(2))
    println(f"{held.length()}")
"#,
        "7 6\n1",
    );
}

const SIZED_HOLDER: &str = r#"
class Holder<T>
    var value T
    fn init(value T)
        self.value = value

class Large<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)
"#;

fn with_sized_holder(main: &str) -> String {
    format!("{SIZED_HOLDER}\n{main}")
}

#[test]
fn a_subclass_reached_at_a_value_argument_is_held_where_its_base_is_declared_at_that_value() {
    assert_runs_with_output(
        &with_sized_holder(
            r#"
fn main()
    let h Holder<Array<int, 3>> = Large<3>([4, 5, 6])
    println(f"{h.value[2]} {h.value.length()}")
"#,
        ),
        "6 3",
    );
}

#[test]
fn a_subclass_reached_at_a_value_argument_is_passed_returned_and_stored_as_its_base() {
    assert_runs_with_output(
        &with_sized_holder(
            r#"
class Shelf
    var held Holder<Array<int, 3>>
    fn init(held Holder<Array<int, 3>>)
        self.held = held

fn last(h Holder<Array<int, 3>>) int
    return h.value[2]

fn make() Holder<Array<int, 3>>
    return Large<3>([7, 8, 9])

fn first_or_zero(maybe Holder<Array<int, 3>>?) int
    return match maybe
        Some(h): h.value[0]
        None: 0

fn main()
    var shelf = Shelf(Large<3>([1, 2, 3]))
    shelf.held = Large<3>([4, 5, 6])
    let first = first_or_zero(Large<3>([10, 11, 12]))
    println(f"{last(Large<3>([1, 2, 3]))} {make().value[0]} {shelf.held.value[1]} {first}")
"#,
        ),
        "3 7 5 10",
    );
}

#[test]
fn a_generic_function_binds_its_parameter_through_a_subclass_reached_at_a_value_argument() {
    assert_runs_with_output(
        &with_sized_holder(
            r#"
fn first<T>(h Holder<T>) T
    return h.value

fn main()
    let a = first(Large<3>([4, 5, 6]))
    println(f"{a[1]} {a.length()}")
"#,
        ),
        "5 3",
    );
}

#[test]
fn a_subclass_passing_its_value_parameter_on_is_held_where_its_base_is_declared() {
    assert_runs_with_output(
        r#"
abstract class Base<T, Size>
    fn size() int
        return Size

class Kid<T, Size> extends Base<T, Size>
    var v T
    fn init(v T)
        self.v = v

fn main()
    let b Base<int, 7> = Kid<int, 7>(2)
    println(f"{b.size()}")
"#,
        "7",
    );
}

#[test]
fn a_generic_call_returning_a_subclass_at_a_value_argument_is_held_where_its_base_is_declared() {
    assert_runs_with_output(
        r#"
abstract class Base<T, Size>
    fn size() int
        return Size

class Kid<T, Size> extends Base<T, Size>
    var v T
    fn init(v T)
        self.v = v

fn make<T>(v T) Kid<T, 4>
    return Kid<T, 4>(v)

fn main()
    let b Base<int, 4> = make(2)
    println(f"{b.size()}")
"#,
        "4",
    );
}

#[test]
fn a_subclass_reached_at_another_value_argument_is_refused_where_its_base_is_declared() {
    assert_compiler_error(
        &with_sized_holder(
            r#"
fn main()
    let h Holder<Array<int, 2>> = Large<3>([4, 5, 6])
    println(f"{h.value.length()}")
"#,
        ),
        "Large<3>",
    );
}

const SIZED_OP: &str = r#"
trait Op<V>
    fn run(a V) V
        return a

class Holder<Size> implements Op<Array<int, Size>>
    var n int
"#;

fn with_sized_op(rest: &str) -> String {
    format!("{SIZED_OP}\n{rest}")
}

#[test]
fn an_override_of_a_default_its_base_reaches_at_a_value_parameter_is_read_at_that_parameter() {
    assert_runs_with_output(
        &with_sized_op(
            r#"
class Kid<Size> extends Holder<Size>
    fn run(a Array<int, Size>) Array<int, Size>
        return a

fn main()
    let k = Kid<2>(1)
    println(f"{k.run([3, 4])[1]}")
"#,
        ),
        "4",
    );
}

#[test]
fn an_override_of_a_default_its_base_reaches_at_a_value_parameter_at_another_size_is_refused() {
    assert_compiler_error(
        &with_sized_op(
            r#"
class Kid<Size> extends Holder<Size>
    fn run(a Array<int, 3>) Array<int, 3>
        return a

fn main()
    let k = Kid<3>(1)
    println(f"{k.run([3, 4, 5])[1]}")
"#,
        ),
        "expected [int; Size], got [int; 3]",
    );
}

#[test]
fn an_equals_taking_the_base_a_clause_reaches_at_a_value_parameter_is_the_class_equality() {
    assert_runs_with_output(
        &with_sized_holder(
            r#"
class Sized<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)
    fn equals(other Holder<Array<int, Size>>) bool
        return self.value[0] == other.value[0]

fn main()
    println(f"{Sized<2>([1, 2]) == Sized<2>([1, 3])} {Sized<2>([1, 2]) == Sized<2>([4, 2])}")
"#,
        ),
        "true false",
    );
}

#[test]
fn an_equals_taking_the_base_at_another_size_is_no_class_equality() {
    assert_compiler_error(
        &with_sized_holder(
            r#"
class Sized<Size> extends Holder<Array<int, Size>>
    fn init(value Array<int, Size>)
        super.init(value)
    fn equals(other Holder<Array<int, 3>>) bool
        return self.value[0] == other.value[0]

fn main()
    println(f"{Sized<2>([1, 2]) == Sized<2>([1, 3])}")
"#,
        ),
        "'Sized' has no equality",
    );
}

#[test]
fn an_override_of_a_default_its_base_reaches_at_a_value_parameter_passed_on_under_another_name_is_read_at_that_name(
) {
    assert_runs_with_output(
        &with_sized_op(
            r#"
class Kid<N> extends Holder<N>
    fn run(a Array<int, N>) Array<int, N>
        return a

fn main()
    println(f"{Kid<2>(1).run([3, 4])[1]}")
"#,
        ),
        "4",
    );
}

#[test]
fn an_override_of_a_default_its_base_reaches_at_a_renamed_value_parameter_at_another_size_is_refused(
) {
    assert_compiler_error(
        &with_sized_op(
            r#"
class Kid<N> extends Holder<N>
    fn run(a Array<int, 3>) Array<int, 3>
        return a

fn main()
    println(f"{Kid<3>(1).run([3, 4, 5])[1]}")
"#,
        ),
        "expected [int; N], got [int; 3]",
    );
}

#[test]
fn an_override_of_a_base_method_written_at_a_value_parameter_passed_on_under_another_name_is_read_at_that_name(
) {
    assert_runs_with_output(
        r#"
class Holder<Size>
    var n int
    fn run(a Array<int, Size>) Array<int, Size>
        return a

class Kid<N> extends Holder<N>
    fn run(a Array<int, N>) Array<int, N>
        return a

fn main()
    println(f"{Kid<2>(1).run([3, 4])[1]}")
"#,
        "4",
    );
}

#[test]
fn an_override_of_a_default_reached_through_two_renaming_bases_is_read_at_the_last_name() {
    assert_runs_with_output(
        &with_sized_op(
            r#"
class Mid<M> extends Holder<M>
    var m int

class Kid<N> extends Mid<N>
    fn run(a Array<int, N>) Array<int, N>
        return a

fn main()
    println(f"{Kid<2>(1, 2).run([3, 4])[1]}")
"#,
        ),
        "4",
    );
}

const SIZED_PLUS_OP: &str = r#"
trait Op<V>
    fn run(a V) V
        return a

class Holder<Size> implements Op<Array<int, Size + 1>>
    var n int
"#;

#[test]
fn an_override_of_a_default_at_arithmetic_over_a_renamed_value_parameter_is_read_at_the_new_name() {
    assert_runs_with_output(
        &format!(
            "{SIZED_PLUS_OP}{}",
            r#"
class Kid<N> extends Holder<N>
    fn run(a Array<int, N + 1>) Array<int, N + 1>
        return a

fn main()
    println(f"{Kid<2>(1).run([3, 4, 5])[2]}")
"#
        ),
        "5",
    );
}

#[test]
fn an_override_of_a_default_at_arithmetic_over_a_renamed_value_parameter_at_another_size_is_refused(
) {
    assert_compiler_error(
        &format!(
            "{SIZED_PLUS_OP}{}",
            r#"
class Kid<N> extends Holder<N>
    fn run(a Array<int, N>) Array<int, N>
        return a

fn main()
    println(f"{Kid<3>(1).run([3, 4, 5])[2]}")
"#
        ),
        "expected [int; N + 1], got [int; N]",
    );
}

#[test]
fn an_equals_taking_the_base_through_a_renamed_value_parameter_is_the_class_equality() {
    assert_runs_with_output(
        &with_sized_holder(
            r#"
class Kid<N> extends Large<N>
    fn init(value Array<int, N>)
        super.init(value)
    fn equals(other Holder<Array<int, N>>) bool
        return self.value[0] == other.value[0]

fn main()
    println(f"{Kid<2>([1, 2]) == Kid<2>([1, 3])} {Kid<2>([1, 2]) == Kid<2>([4, 2])}")
"#,
        ),
        "true false",
    );
}

/// A value parameter named as a module constant is the parameter: the field
/// is sized by the argument the class is reached at, not by the constant.
#[test]
fn a_value_parameter_named_as_a_module_constant_sizes_the_field_by_its_argument() {
    assert_runs_with_output(
        "
use system.collections.array

const Size = 4

class Buf<T, Size>
    var vals Array<T, Size>

    public fn last() T: self.vals[self.vals.length() - 1]

fn main()
    let b = Buf<int, 3>([1, 2, 3])
    println(f\"{b.last()} {b.vals.length()}\")
",
        "3 3",
    );
}

/// The same inside a method: its parameter is sized by the class's value
/// parameter, not by the module constant of that name.
#[test]
fn a_value_parameter_named_as_a_module_constant_sizes_a_method_parameter_by_its_argument() {
    assert_runs_with_output(
        "
use system.collections.array

const Size = 4

class Buf<T, Size>
    var vals Array<T, Size>

    public fn replaced(with Array<T, Size>) T: with[0]

fn main()
    let b = Buf<int, 2>([1, 2])
    println(f\"{b.replaced([5, 6])}\")
",
        "5",
    );
}
