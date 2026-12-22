// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A set, a map and a list match elements of a class other classes extend by
//! the rule `==` applies to them: instances of different runtime classes are
//! different elements, and two of one class compare through that class's own
//! `equals`. A set or map places them by the runtime class's own `hash`, so a
//! subclass whose `equals` and `hash` disagree with its base's is matched by
//! its own pair.

use super::class_equality_across_inheritance::{
    NARROWED_OVER_GENERATED, NARROWED_TO_ITS_NAME, NARROWED_TO_SELF,
};
use super::utils::*;

const GENERATED: &str = r#"
use system.collections.list
use system.collections.set
use system.collections.map

class Named implements Equatable, Hashable
    var name String
    fn init(name String)
        self.name = name

class Tagged extends Named
    var tag int
    fn init(name String, tag int)
        super.init(name)
        self.tag = tag
"#;

/// A subclass matching its instances by the length of the name alone, where
/// its base matches by the whole name.
const BY_LENGTH: &str = r#"
use system.collections.set
use system.collections.map

class Named
    var name String
    fn init(name String)
        self.name = name
    public fn equals(other Named) bool
        return self.name == other.name
    public fn hash() int
        return self.name.hash()

class Sized extends Named
    fn init(name String)
        super.init(name)
    public fn equals(other Named) bool
        return self.name.length() == other.name.length()
    public fn hash() int
        return self.name.length()
"#;

fn program(classes: &str, main: &str) -> String {
    format!("{classes}\n{main}")
}

#[test]
fn test_a_set_holds_a_base_and_a_subclass_instance_with_equal_fields_apart() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    var names = Set<Named>()
    names.add(Named("a"))
    names.add(Tagged("a", 1))
    println(f"{names.length()}")
    names.add(Tagged("a", 1))
    println(f"{names.length()}")
    println(f"{names.contains(Tagged('a', 2))},{names.contains(Tagged('a', 1))}")
    println(f"{names.contains(Named('a'))},{names.contains(Named('b'))}")
"#,
        ),
        "2\n2\nfalse,true\ntrue,false",
    );
}

#[test]
fn test_a_map_keeps_a_base_key_and_a_subclass_key_with_equal_fields_apart() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    var counts = Map<Named, int>()
    counts[Named("a")] = 1
    counts[Tagged("a", 1)] = 2
    counts[Tagged("a", 1)] = 3
    println(f"{counts.length()}")
    println(f"{counts[Named('a')]},{counts[Tagged('a', 1)]}")
    println(f"{counts.contains_key(Tagged('a', 2))}")
"#,
        ),
        "2\n1,3\nfalse",
    );
}

#[test]
fn test_list_membership_compares_the_runtime_classes_of_its_elements() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    var items = List<Named>()
    items.push(Tagged("a", 1))
    items.push(Named("a"))
    println(f"{items.contains(Tagged('a', 2))},{items.contains(Tagged('a', 1))}")
    println(f"{items.index_of(Named('a'))},{items.index_of(Tagged('a', 1))}")
"#,
        ),
        "false,true\nSome(1),Some(0)",
    );
}

#[test]
fn test_a_set_places_a_subclass_instance_by_its_own_hash() {
    assert_runs_with_output(
        &program(
            BY_LENGTH,
            r#"
fn main()
    var names = Set<Named>()
    names.add(Sized("ab"))
    names.add(Sized("cd"))
    names.add(Named("ab"))
    println(f"{names.length()}")
    println(f"{names.contains(Sized('xy')) },{names.contains(Sized('xyz'))}")
    println(f"{names.contains(Named('ab'))},{names.contains(Named('cd'))}")
"#,
        ),
        "2\ntrue,false\ntrue,false",
    );
}

#[test]
fn test_a_map_matches_subclass_keys_by_their_own_equals_and_hash() {
    assert_runs_with_output(
        &program(
            BY_LENGTH,
            r#"
fn main()
    var counts = Map<Named, int>()
    counts[Sized("ab")] = 1
    counts[Sized("cd")] = 2
    counts[Named("ab")] = 3
    println(f"{counts.length()}")
    println(f"{counts[Sized('xy')]},{counts[Named('ab')]}")
"#,
        ),
        "2\n2,3",
    );
}

const NARROWED_CONTAINERS: &str = r#"
fn main()
    var names = Set<Named>()
    names.add(Named("a"))
    names.add(Tagged("a", 1))
    names.add(Tagged("a", 1))
    names.add(Tagged("a", 2))
    println(f"{names.length()},{names.contains(Tagged('a', 2))},{names.contains(Tagged('a', 3))},{names.contains(Named('a'))}")
    var tags = Set<Tagged>()
    tags.add(Tagged("a", 1))
    tags.add(Tagged("a", 1))
    tags.add(Tagged("a", 2))
    println(f"{tags.length()},{tags.contains(Tagged('a', 2))},{tags.contains(Tagged('b', 1))}")
"#;

const NARROWED_CONTAINERS_OUTPUT: &str = "3,true,false,true\n2,true,false";

fn with_sets(classes: &str) -> String {
    format!("use system.collections.set\n{classes}")
}

#[test]
fn test_sets_match_a_subclass_by_its_equals_taking_self() {
    assert_runs_with_output(
        &program(&with_sets(NARROWED_TO_SELF), NARROWED_CONTAINERS),
        NARROWED_CONTAINERS_OUTPUT,
    );
}

#[test]
fn test_sets_match_a_subclass_by_its_equals_taking_its_own_class_by_name() {
    assert_runs_with_output(
        &program(&with_sets(NARROWED_TO_ITS_NAME), NARROWED_CONTAINERS),
        NARROWED_CONTAINERS_OUTPUT,
    );
}

#[test]
fn test_sets_match_a_subclass_narrowing_a_generated_base_equals() {
    assert_runs_with_output(
        &program(&with_sets(NARROWED_OVER_GENERATED), NARROWED_CONTAINERS),
        NARROWED_CONTAINERS_OUTPUT,
    );
}

#[test]
fn test_a_set_of_the_subclass_matches_through_an_equals_taking_the_base() {
    assert_runs_with_output(
        &program(
            BY_LENGTH,
            r#"
fn main()
    var sizes = Set<Sized>()
    sizes.add(Sized("ab"))
    sizes.add(Sized("cd"))
    sizes.add(Sized("xyz"))
    println(f"{sizes.length()},{sizes.contains(Sized('qq'))},{sizes.contains(Sized('q'))}")
"#,
        ),
        "2,true,false",
    );
}

#[test]
fn test_set_and_map_removal_and_iteration_match_by_runtime_class() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    var names = Set<Named>()
    names.add(Named("a"))
    names.add(Tagged("a", 1))
    names.add(Tagged("b", 2))
    names.remove(Tagged("a", 1))
    println(f"{names.length()},{names.contains(Named('a'))},{names.contains(Tagged('a', 1))}")
    names.remove(Named("a"))
    var seen = 0
    for _name in names
        seen = seen + 1
    println(f"{names.length()},{seen},{names.contains(Tagged('b', 2))}")
    var counts = Map<Named, int>()
    counts[Named("a")] = 1
    counts[Tagged("a", 1)] = 2
    counts.remove(Named("a"))
    println(f"{counts.length()},{counts.contains_key(Tagged('a', 1))},{counts.contains_key(Named('a'))}")
    var total = 0
    for _key, value in counts
        total = total + value
    println(f"{total}")
"#,
        ),
        "2,true,false\n1,1,true\n1,true,false\n2",
    );
}

#[test]
fn test_hash_called_on_a_value_held_at_the_base_runs_the_runtime_class_hash() {
    assert_runs_with_output(
        &program(
            &BY_LENGTH.replace("class Named\n", "class Named implements Hashable\n"),
            r#"
fn hashed<T implements Hashable>(value T) int
    return value.hash()

fn main()
    let s Named = Sized("abc")
    println(f"{s.hash()},{hashed(s)},{Named('abc').hash() == s.hash()}")
"#,
        ),
        "3,3,false",
    );
}

#[test]
fn test_membership_in_a_list_and_an_array_compares_runtime_classes() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
fn main()
    let items = [Named("a"), Tagged("a", 1)]
    let fixed [Named; 2] = [Named("x"), Tagged("x", 3)]
    println(f"{Tagged('a', 1) in items},{Tagged('a', 2) in items},{Named('a') in items}")
    println(f"{Named('x') in fixed},{Tagged('x', 4) in fixed},{Tagged('x', 3) in fixed}")
"#,
        ),
        "true,false,true\ntrue,false,true",
    );
}

#[test]
fn test_enum_payloads_holding_the_base_compare_runtime_classes() {
    assert_runs_with_output(
        &program(
            GENERATED,
            r#"
enum Slot
    Empty
    Held(Named)

fn main()
    let s1 = Slot.Held(Named("a"))
    let s2 = Slot.Held(Tagged("a", 1))
    let s3 = Slot.Held(Tagged("a", 1))
    println(f"{s1 == s2},{s2 == s3},{s1 == Slot.Empty},{s2 != s1}")
"#,
        ),
        "false,true,false,true",
    );
}
