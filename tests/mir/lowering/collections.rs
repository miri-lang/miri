// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use crate::mir::utils::{mir_snapshot_contains_test, mir_snapshot_test};

#[test]
fn test_tuple_literal() {
    mir_snapshot_test(
        "fn main(): let t = (1, 2, 3)",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: (int, int, int) name "t" user
              bb0: {
                live _1;
                _1 = aggregate tuple<(int, int, int)>(const i8 1: int, const i8 2: int, const i8 3: int);
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_empty_tuple() {
    mir_snapshot_test(
        "fn main(): let unit = ()",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: () name "unit" user
              bb0: {
                live _1;
                _1 = aggregate tuple<()>();
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_list_literal() {
    mir_snapshot_test(
        "fn main(): let l = [1, 2, 3]",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: Array<int, #3> name "l" user
              bb0: {
                live _1;
                _1 = aggregate array(const i8 1: int, const i8 2: int, const i8 3: int);
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_set_literal() {
    mir_snapshot_contains_test(
        "fn main(): let s = {1, 2, 3}",
        &[
            r#"let _1: Set<int> name "s" user"#,
            "_1 = aggregate set()",
            r#"call _2 = func (runtime "miri_rt_set_add"): identifier(copy _1, const i8 1: int) modes [borrowed, donated] -> bb1"#,
            r#"call _3 = func (runtime "miri_rt_set_add"): identifier(copy _1, const i8 2: int) modes [borrowed, donated] -> bb2"#,
            r#"call _4 = func (runtime "miri_rt_set_add"): identifier(copy _1, const i8 3: int) modes [borrowed, donated] -> bb3"#,
        ],
    );
}

#[test]
fn test_map_literal() {
    mir_snapshot_contains_test(
        r#"fn main(): let m = {"a": 1, "b": 2}"#,
        &[
            r#"let _1: Map<string, int> name "m" user"#,
            "_1 = aggregate map()",
            r#"call _2 = func (runtime "miri_rt_map_set"): identifier(copy _1, const str "a": string, const i8 1: int) modes [borrowed, donated, donated] -> bb1"#,
            r#"call _3 = func (runtime "miri_rt_map_set"): identifier(copy _1, const str "b": string, const i8 2: int) modes [borrowed, donated, donated] -> bb2"#,
        ],
    );
}

#[test]
fn test_nested_tuple() {
    mir_snapshot_contains_test(
        "fn main(): let nested = ((1, 2), (3, 4))",
        &[r#"let _1: ((int, int), (int, int)) name "nested" user"#],
    );
}

#[test]
fn test_list_index_access() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let l = [10, 20, 30]
    let x = l[1]
"#,
        &[
            r#"let _1: Array<int, #3> name "l" user"#,
            r#"let _2: int name "x" user"#,
            "_1[_3]",
        ],
    );
}

#[test]
fn test_tuple_index_access() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let t = (1, 2, 3)
    let x = t[0]
"#,
        &[
            r#"let _1: (int, int, int) name "t" user"#,
            r#"let _2: int name "x" user"#,
            "_1.0",
        ],
    );
}

#[test]
fn test_tuple_index_by_a_value_reads_through_an_index_projection() {
    mir_snapshot_contains_test(
        r#"
fn main()
    let t = (1, 2, 3)
    var i = 1
    let x = t[i]
"#,
        &[
            r#"let _1: (int, int, int) name "t" user"#,
            r#"let _2: int name "i" user"#,
            r#"let _3: int name "x" user"#,
            "_1[_2]",
        ],
    );
}

#[test]
fn test_empty_list() {
    // Nothing names the element, so it stays the array's own open argument.
    mir_snapshot_contains_test(
        "fn main(): let l = []",
        &[
            r#"let _1: Array<'"'T", #0> name "l" user"#,
            "_1 = aggregate array()",
        ],
    );
}

#[test]
fn test_nested_list() {
    mir_snapshot_contains_test(
        "fn main(): let l = [[1, 2], [3, 4]]",
        &[r#"let _1: Array<Array<int, #2>, #2> name "l" user"#],
    );
}

#[test]
fn test_single_element_tuple() {
    mir_snapshot_test(
        "fn main(): let t = (42,)",
        r#"
            body "" cpu args 0 source 0 {
              signature {
              }
              generics {
              }
              captures {
              }
              let _0: void
              let _1: (int,) name "t" user
              bb0: {
                live _1;
                _1 = aggregate tuple<(int,)>(const i8 42: int);
                dead _1 scope;
                return
              }
            }
        "#,
    );
}

#[test]
fn test_large_tuple() {
    mir_snapshot_contains_test(
        "fn main(): let t = (1, 2, 3, 4, 5, 6, 7, 8, 9, 10)",
        &[r#"let _1: (int, int, int, int, int, int, int, int, int, int) name "t" user"#],
    );
}

#[test]
fn test_large_list() {
    mir_snapshot_contains_test(
        "fn main(): let l = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]",
        &[r#"let _1: Array<int, #15> name "l" user"#],
    );
}

#[test]
fn test_list_push_projected_field_types_the_field_not_the_base() {
    mir_snapshot_contains_test(
        r#"
use system.collections.list

struct Order
    amount int

fn main()
    let o = Order(100)
    var l = List<int>()
    l.push(o.amount)
"#,
        &[
            // The projected field reaches `miri_rt_list_push` as the place it is
            // read from: reference counting and the element ABI type it by the
            // field, so a plain integer is neither counted nor given a pointer
            // slot. Nothing runs between the copy-on-write check and the push,
            // which lends the list it writes, so reads it by copy.
            r#"call _3 = func (runtime "miri_rt_list_cow"): identifier(move _2) modes [owned] -> bb2"#,
            r#"call _4 = func (runtime "miri_rt_list_push"): identifier(copy _2, copy _1.0) modes [borrowed, donated] -> bb3"#,
        ],
    );
}

#[test]
fn test_array_set_projected_field_types_the_field_not_the_base() {
    mir_snapshot_contains_test(
        r#"
struct Order
    amount int

fn main()
    let o = Order(100)
    var a = [0, 0]
    a.set(0, o.amount)
"#,
        &[
            // The projected field is stored as the place it is read from, the
            // way `a[0] = o.amount` stores it: reference counting types it by
            // the field, so a plain integer is never counted, and no temp of
            // the store's own stands between the store and the value's end.
            r#"call _3 = func (runtime "miri_rt_array_cow"): identifier(move _2) modes [owned] -> bb1"#,
            "_2[_4] = use copy _1.0",
        ],
    );
}

/// Every call `body` makes to a runtime entry point, with the modes it passes
/// and the modes the entry point's declaration states.
fn runtime_call_modes(
    body: &miri::mir::Body,
) -> Vec<(String, Vec<miri::mir::ArgMode>, Vec<miri::mir::ArgMode>)> {
    use miri::mir::terminator::arg_mode;
    use miri::mir::{ArgMode, TerminatorKind};
    (body.basic_blocks.iter())
        .filter_map(|block| block.terminator.as_ref())
        .filter_map(|terminator| match &terminator.kind {
            TerminatorKind::Call {
                func,
                args,
                arg_modes,
                ..
            } => {
                let effect = func.called_runtime_effect()?;
                let passed = (0..args.len()).map(|at| arg_mode(arg_modes, at)).collect();
                let declared = (0..args.len())
                    .map(|at| {
                        if effect.stores(at) {
                            ArgMode::Donated
                        } else if effect.takes_over(at) {
                            ArgMode::Owned
                        } else {
                            arg_mode(arg_modes, at)
                        }
                    })
                    .collect();
                let name = func.called_runtime_name().unwrap_or_default().to_string();
                Some((name, passed, declared))
            }
            _ => None,
        })
        .collect()
}

/// A copy-on-write entry point takes its receiver over and hands back a
/// reference, so the call hands the receiver over rather than lending it.
#[test]
fn a_copy_on_write_receiver_is_handed_over() {
    let body = crate::mir::utils::mir_lower_code(
        "use system.collections.list\n\nfn main()\n    var l = List([1, 2])\n    let m = l\n    l.push(3)\n    println(f\"{m.length()}\")\n",
    );
    let calls = runtime_call_modes(&body);
    let cow = calls.iter().find(|(name, ..)| name.ends_with("_cow"));
    let (_, passed, _) = cow.unwrap_or_else(|| panic!("no copy-on-write call in\n{body}"));
    assert_eq!(passed.first(), Some(&miri::mir::ArgMode::Owned), "\n{body}");
}

/// Every runtime call lowering emits passes each argument in the mode its
/// entry point's declaration states.
#[test]
fn every_runtime_call_passes_its_declared_modes() {
    let body = crate::mir::utils::mir_lower_code(
        r#"
use system.collections.list

fn main()
    var l = List([1, 2])
    l.push(3)
    l[0] = 4
    var m = {"a": 1}
    m["b"] = 2
    var s = {1, 2}
    s.add(3)
    let t = "abc"
    let u = f"{t}{l.length()}x"
    println(f"{u}{t[0]}{m.length()}{s.length()}")
"#,
    );
    for (name, passed, declared) in runtime_call_modes(&body) {
        assert_eq!(passed, declared, "the call to {name} in\n{body}");
    }
}
