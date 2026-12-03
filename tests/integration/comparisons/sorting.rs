// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! How `sort()` orders the elements it is given.
//!
//! A collection whose elements are values orders them by those values. A
//! collection whose elements are references orders them by what each reference
//! points at, which the element type answers through `compare`. Every element
//! compared here is built at run time, so the order allocations happen to fall
//! in cannot supply a right answer by accident.

use super::utils::{
    assert_compiler_error, assert_heap_guard_output, assert_runs_with_output, assert_runtime_error,
};

#[test]
fn test_sort_orders_runtime_built_strings_alphabetically() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var words = List<String>()
    words.push("PEAR".to_lower())
    words.push("APPLE".to_lower())
    words.push("FIG".to_lower())
    words.push("DATE".to_lower())
    words.sort()
    println(",".join(words))
"#,
        "apple,date,fig,pear",
    );
}

#[test]
fn test_sort_orders_strings_the_allocator_handed_out_in_reverse() {
    // Pushed in descending alphabetical order, so ascending allocation order
    // and ascending content order disagree on every pair.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var words = List<String>()
    words.push("ZEBRA".to_lower())
    words.push("YAK".to_lower())
    words.push("OWL".to_lower())
    words.push("ANT".to_lower())
    words.sort()
    println(",".join(words))
"#,
        "ant,owl,yak,zebra",
    );
}

#[test]
fn test_sort_orders_a_list_built_from_a_literal_of_strings() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var words = List(["pear".to_upper().to_lower(), "apple".to_upper().to_lower()])
    words.sort()
    println(",".join(words))
"#,
        "apple,pear",
    );
}

#[test]
fn test_sort_orders_the_pieces_a_split_hands_back() {
    // The runtime builds the list `split` returns. Its pieces are allocated one
    // after another in the order they appear, and all have one length, so they
    // come from one size class: their addresses run in source order, either
    // way round, and neither direction is alphabetical. The same pieces pushed
    // by the program sort the same way.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var pieces = "pear,kiwi,date,plum,lime".split(",")
    pieces.sort()
    var pushed = List<String>()
    for piece in "pear,kiwi,date,plum,lime".split(",")
        pushed.push(piece)
    pushed.sort()
    println(",".join(pieces))
    println(f"{pieces == pushed}")
"#,
        "date,kiwi,lime,pear,plum\ntrue",
    );
}

#[test]
fn test_sort_orders_an_array_of_strings_by_content() {
    assert_runs_with_output(
        r#"
fn main()
    var words = ["PEAR".to_lower(), "APPLE".to_lower(), "FIG".to_lower()]
    words.sort()
    println(f"{words[0]},{words[1]},{words[2]}")
"#,
        "apple,fig,pear",
    );
}

#[test]
fn test_sort_uses_the_element_types_own_compare() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Weight implements Comparable
    grams int

    fn init(grams int)
        self.grams = grams

    public fn compare(other Self) int
        return self.grams - other.grams

fn main()
    var l = List<Weight>()
    l.push(Weight(10))
    l.push(Weight(30))
    l.push(Weight(20))
    l.sort()
    println(f"{l[0].grams},{l[1].grams},{l[2].grams}")
"#,
        "10,20,30",
    );
}

#[test]
fn test_sort_uses_a_compare_that_orders_descending() {
    // The element type decides the order, so a `compare` written the other way
    // round is honoured rather than corrected.
    assert_runs_with_output(
        r#"
use system.collections.list

class Rank implements Comparable
    score int

    fn init(score int)
        self.score = score

    public fn compare(other Self) int
        return other.score - self.score

fn main()
    var l = List<Rank>()
    l.push(Rank(20))
    l.push(Rank(10))
    l.push(Rank(30))
    l.sort()
    println(f"{l[0].score},{l[1].score},{l[2].score}")
"#,
        "30,20,10",
    );
}

#[test]
fn test_sort_uses_the_compare_of_a_generic_element_class() {
    assert_runs_with_output(
        r#"
use system.collections.list

class Box<T> implements Comparable
    rank int

    fn init(rank int)
        self.rank = rank

    public fn compare(other Self) int
        return self.rank - other.rank

fn main()
    var l = List<Box<int>>()
    l.push(Box<int>(20))
    l.push(Box<int>(10))
    l.push(Box<int>(30))
    l.sort()
    println(f"{l[0].rank},{l[1].rank},{l[2].rank}")
"#,
        "10,20,30",
    );
}

#[test]
fn test_a_generic_element_class_compares_at_its_own_instantiation() {
    // The comparator reaches the body compiled for `String`, not the shared one
    // written against the parameter — which would compare the two payloads by
    // address and answer with allocation order.
    assert_runs_with_output(
        r#"
use system.collections.list

class Tagged<T> implements Comparable
    value T

    fn init(value T)
        self.value = value

    public fn compare(other Self) int
        if self.value < other.value
            return -1
        if other.value < self.value
            return 1
        return 0

fn main()
    var l = List<Tagged<String>>()
    l.push(Tagged<String>("PEAR".to_lower()))
    l.push(Tagged<String>("APPLE".to_lower()))
    l.push(Tagged<String>("FIG".to_lower()))
    l.sort()
    println(f"{l[0].value},{l[1].value},{l[2].value}")
"#,
        "apple,fig,pear",
    );
}

#[test]
fn test_sort_uses_a_compare_an_abstract_base_defines() {
    // The element type is the abstract base, and the body answering for it is
    // the one that base compiled. What rules a type out of being compared is a
    // `compare` with no body, not an abstract declaration carrying one.
    assert_runs_with_output(
        r#"
use system.collections.list

public abstract class Shape implements Comparable
    area int

    fn init(area int)
        self.area = area

    public fn compare(other Self) int
        return self.area - other.area

class Square extends Shape
    fn init(area int)
        super.init(area)

fn main()
    var l = List<Shape>()
    l.push(Square(20))
    l.push(Square(10))
    l.push(Square(30))
    l.sort()
    println(f"{l[0].area},{l[1].area},{l[2].area}")
"#,
        "10,20,30",
    );
}

#[test]
fn test_sort_orders_a_list_a_transform_produced() {
    // The list `map` hands back carries the comparator of the element type it
    // was instantiated at.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var words = List<String>()
    words.push("PEAR")
    words.push("APPLE")
    words.push("FIG")
    var lowered = words.map(fn(w String) String: w.to_lower())
    lowered.sort()
    println(",".join(lowered))
"#,
        "apple,fig,pear",
    );
}

#[test]
fn test_sort_of_a_cloned_list_of_strings_orders_by_content() {
    // The clone carries the element comparator the source was given.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var words = List<String>()
    words.push("PEAR".to_lower())
    words.push("APPLE".to_lower())
    var copy = words.clone()
    copy.sort()
    println(",".join(copy))
"#,
        "apple,pear",
    );
}

#[test]
fn test_sort_of_one_string_and_of_none_are_left_alone() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var empty = List<String>()
    empty.sort()
    var one = List<String>()
    one.push("PEAR".to_lower())
    one.sort()
    println(f"{empty.length()},{one.length()},{one[0]}")
"#,
        "0,1,pear",
    );
}

#[test]
fn test_sort_keeps_equal_strings_and_orders_around_them() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var words = List<String>()
    words.push("PEAR".to_lower())
    words.push("APPLE".to_lower())
    words.push("PEAR".to_lower())
    words.push("APPLE".to_lower())
    words.sort()
    println(",".join(words))
"#,
        "apple,apple,pear,pear",
    );
}

#[test]
fn test_sorting_a_struct_without_ordering_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.list

struct P
    v int

fn main()
    var l = List<P>()
    l.push(P(3))
    l.push(P(1))
    l.sort()
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_sorting_a_class_without_ordering_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.list

class Box
    v int

    fn init(v int)
        self.v = v

fn main()
    var l = List<Box>()
    l.push(Box(3))
    l.sort()
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_sorting_an_array_without_ordering_is_refused() {
    assert_compiler_error(
        r#"
struct P
    v int

fn main()
    var a = [P(3), P(1)]
    a.sort()
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_sorting_a_list_of_lists_is_refused() {
    assert_compiler_error(
        r#"
use system.collections.list

fn main()
    var rows = List<[int]>()
    rows.push(List([2, 1]))
    rows.sort()
"#,
        "MER_TYP_075",
    );
}

#[test]
fn test_each_element_type_takes_the_path_its_values_allow() {
    // One program, both paths. The integers are ordered by the bytes the list
    // stores, which for them is the value; the strings and the class instances
    // are references, so each is ordered by a comparator calling the element
    // type's own `compare`. A type that answers neither is not sorted at all —
    // it is refused, which the rejection tests above pin.
    assert_runs_with_output(
        r#"
use system.collections.list

class Weight implements Comparable
    grams int

    fn init(grams int)
        self.grams = grams

    public fn compare(other Self) int
        return self.grams - other.grams

fn main()
    var numbers = List<int>()
    numbers.push(30)
    numbers.push(10)
    numbers.push(20)
    numbers.sort()

    var words = List<String>()
    words.push("PEAR".to_lower())
    words.push("APPLE".to_lower())

    words.sort()

    var weights = List<Weight>()
    weights.push(Weight(20))
    weights.push(Weight(10))
    weights.sort()

    println(f"{numbers[0]},{numbers[1]},{numbers[2]} {words[0]},{words[1]} {weights[0].grams},{weights[1].grams}")
"#,
        "10,20,30 apple,pear 10,20",
    );
}

#[test]
fn test_ints_sort_by_value() {
    // Integer elements are the bytes the list stores, so they take the path
    // that reads those bytes as a number rather than a comparator call.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<int>()
    l.push(30)
    l.push(-10)
    l.push(20)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]}")
"#,
        "-10,20,30",
    );
}

#[test]
fn test_floats_sort_by_value() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<float>()
    l.push(3.5)
    l.push(-1.5)
    l.push(2.25)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]}")
"#,
        "-1.5,2.25,3.5",
    );
}

#[test]
fn test_booleans_sort_by_value() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<bool>()
    l.push(true)
    l.push(false)
    l.push(true)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]}")
"#,
        "false,true,true",
    );
}

#[test]
fn test_unsigned_64_bit_values_above_the_signed_maximum_sort_last() {
    // The largest `u64` has its top bit set, which a signed reading of the same
    // bytes takes for the most negative number.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<u64>()
    let big u64 = 18446744073709551615
    let above_signed u64 = 9223372036854775808
    let small u64 = 1
    l.push(big)
    l.push(small)
    l.push(above_signed)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]}")
"#,
        "1,9223372036854775808,18446744073709551615",
    );
}

#[test]
fn test_unsigned_32_bit_values_above_the_signed_maximum_sort_last() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<u32>()
    let big u32 = 4000000000
    let small u32 = 3
    let middle u32 = 2147483647
    l.push(big)
    l.push(small)
    l.push(middle)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]}")
"#,
        "3,2147483647,4000000000",
    );
}

#[test]
fn test_unsigned_16_and_8_bit_values_above_the_signed_maximum_sort_last() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var wide = List<u16>()
    let wide_big u16 = 65535
    let wide_small u16 = 2
    wide.push(wide_big)
    wide.push(wide_small)
    wide.sort()

    var narrow = List<u8>()
    let narrow_big u8 = 200
    let narrow_small u8 = 7
    narrow.push(narrow_big)
    narrow.push(narrow_small)
    narrow.sort()

    println(f"{wide[0]},{wide[1]} {narrow[0]},{narrow[1]}")
"#,
        "2,65535 7,200",
    );
}

#[test]
fn test_unsigned_values_in_a_list_built_from_a_literal_sort_by_value() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    let big u64 = 18446744073709551615
    let small u64 = 5
    var l = List([big, small])
    l.sort()
    println(f"{l[0]},{l[1]}")
"#,
        "5,18446744073709551615",
    );
}

#[test]
fn test_unsigned_values_in_an_array_sort_by_value() {
    assert_runs_with_output(
        r#"
fn main()
    let big u64 = 18446744073709551615
    let small u64 = 5
    var a = [big, small]
    a.sort()
    println(f"{a[0]},{a[1]}")
"#,
        "5,18446744073709551615",
    );
}

#[test]
fn test_a_cloned_list_of_unsigned_values_sorts_by_value() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<u64>()
    let big u64 = 18446744073709551615
    let small u64 = 5
    l.push(big)
    l.push(small)
    var copy = l.clone()
    copy.sort()
    println(f"{copy[0]},{copy[1]}")
"#,
        "5,18446744073709551615",
    );
}

#[test]
fn test_negative_floats_sort_by_magnitude_below_zero() {
    // IEEE-754 stores a float as sign and magnitude, so the bytes of `-2.5`
    // read as a signed integer land above those of `-1.5`.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<float>()
    l.push(-1.5)
    l.push(0.5)
    l.push(-2.5)
    l.push(-0.25)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]},{l[3]}")
"#,
        "-2.5,-1.5,-0.25,0.5",
    );
}

#[test]
fn test_negative_floats_in_an_array_sort_by_value() {
    assert_runs_with_output(
        r#"
fn main()
    var a = [-1.5, 0.5, -2.5]
    a.sort()
    println(f"{a[0]},{a[1]},{a[2]}")
"#,
        "-2.5,-1.5,0.5",
    );
}

#[test]
fn test_narrow_signed_values_keep_sorting_negatives_first() {
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<i8>()
    let high i8 = 100
    let low i8 = -100
    let zero i8 = 0
    l.push(high)
    l.push(low)
    l.push(zero)
    l.sort()
    println(f"{l[0]},{l[1]},{l[2]}")
"#,
        "-100,0,100",
    );
}

#[test]
fn test_a_list_a_transform_produced_from_unsigned_values_sorts_by_value() {
    // `u64` is laid out like `int`, so only its order tells the list `map` and
    // `filter` build apart from one of signed values.
    assert_runs_with_output(
        r#"
use system.collections.list

fn main()
    var l = List<u64>()
    let big u64 = 18446744073709551615
    let small u64 = 5
    l.push(big)
    l.push(small)
    var mapped = l.map(fn(x u64) u64: x)
    mapped.sort()
    var kept = l.filter(fn(x u64) bool: x > 0)
    kept.sort()
    println(f"{mapped[0]},{mapped[1]} {kept[0]},{kept[1]}")
"#,
        "5,18446744073709551615 5,18446744073709551615",
    );
}

/// A list whose elements reach it back: each `Item` names the `Holder` whose
/// list holds it, and `compare` pushes onto that list once, when armed.
const SELF_REACHING_ITEMS: &str = r#"
use system.collections.list

class Holder
    var items [Item]
    var armed bool
    fn grow(self)
        if self.armed
            self.armed = false
            for j in 0..300
                self.items.push(Item(h: None, k: 1000 + j))

class Item implements Comparable
    var h Holder?
    var k int
    fn compare(self, other Item) int
        match self.h
            Some(h): h.grow()
            None: idle()
        return self.k - other.k

fn idle()
    return
"#;

#[test]
fn test_a_compare_that_grows_the_list_being_sorted_stops_the_program() {
    assert_runtime_error(
        &format!(
            "{SELF_REACHING_ITEMS}
fn main()
    var h = Holder(items: List<Item>(), armed: false)
    for i in 0..8
        h.items.push(Item(h: Some(h), k: 8 - i))
    h.armed = true
    h.items.sort()
    println(f\"{{h.items.length()}}\")
"
        ),
        "the list was changed by the compare of an element it was being sorted by",
    );
}

#[test]
fn test_a_compare_that_reaches_the_list_without_changing_it_sorts_it() {
    assert_heap_guard_output(
        &format!(
            "{SELF_REACHING_ITEMS}
fn main()
    var h = Holder(items: List<Item>(), armed: false)
    for i in 0..8
        h.items.push(Item(h: Some(h), k: 8 - i))
    h.items.sort()
    var out = \"\"
    for it in h.items
        out = out + f\"{{it.k}},\"
    println(out)
    for it in h.items
        var unlinked = it
        unlinked.h = None
"
        ),
        "1,2,3,4,5,6,7,8,",
    );
}

#[test]
fn test_a_compare_that_is_no_order_still_keeps_every_element() {
    assert_heap_guard_output(
        r#"
use system.collections.list

class Coin implements Comparable
    var k int
    public fn compare(other Self) int
        return (self.k * 7 + other.k * 3) % 3 - 1

fn main()
    var l = List<Coin>()
    for i in 0..100
        l.push(Coin(k: i))
    l.sort()
    var seen = List<int>()
    for c in l
        seen.push(c.k)
    seen.sort()
    var same = seen.length() == 100
    for i in 0..100
        if seen[i] != i
            same = false
    println(f"{same}")
"#,
        "true",
    );
}
