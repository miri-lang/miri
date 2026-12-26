// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! Which positions a call through a function-typed parameter lends at run
//! time: those every body of the method's hierarchy lends, through a
//! parameter each body uses only as the callee of a direct call.

use std::collections::{BTreeMap, BTreeSet};

use crate::type_checker::utils::type_checker_result;

const PRELUDE: &str = r#"use system.collections.list

class Conn
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
"#;

/// What `owner.method` lends at run time, over `PRELUDE` then `classes`.
fn lent(classes: &str, (owner, method): (&str, &str)) -> BTreeMap<usize, BTreeSet<usize>> {
    let source = format!("{PRELUDE}{classes}\nfn main()\n    return\n");
    let result = type_checker_result(&source);
    result
        .type_checker
        .parameters_lent_at_run_time(owner, method)
}

fn at(parameter: usize, lent: &[usize]) -> BTreeMap<usize, BTreeSet<usize>> {
    BTreeMap::from([(parameter, lent.iter().copied().collect())])
}

#[test]
fn a_parameter_only_called_lends_what_its_calls_lend() {
    let pool = r#"
class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn fold(start int, f fn(int, Conn) int) int
        var acc = start
        for c in self.items
            acc = f(acc, c)
        return acc
"#;
    assert_eq!(lent(pool, ("Pool", "fold")), at(1, &[1]));
}

/// A `let` naming the parameter is the parameter: a call through it is a
/// call through the parameter, directly or through another such `let`.
#[test]
fn a_parameter_only_called_through_a_let_naming_it_lends_what_its_calls_lend() {
    let pool = r#"
class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn fold(start int, f fn(int, Conn) int) int
        let g = f
        let h = g
        var acc = start
        for c in self.items
            acc = h(acc, c)
        return acc
"#;
    assert_eq!(lent(pool, ("Pool", "fold")), at(1, &[1]));
}

#[test]
fn a_parameter_handed_on_stored_or_captured_lends_nothing_at_run_time() {
    for escape in [
        "        var g = f\n",
        "        let g = f\n        self.saved = Some(g)\n",
        "        let g = f\n        let wrapped = fn(c Conn) bool: g(c)\n",
        "        let g = f\n        fn nested(c Conn) bool: g(c)\n",
        "        self.saved = Some(f)\n",
        "        let wrapped = fn(c Conn) bool: f(c)\n",
        "        fn nested(c Conn) bool: f(c)\n",
    ] {
        let pool = format!(
            r#"
class Pool
    var items List<Conn>
    var saved Option<fn(Conn) bool>
    fn init()
        self.items = List<Conn>()
        self.saved = None
    fn count(f fn(Conn) bool) int
{escape}        var n = 0
        for c in self.items
            if f(c): n += 1
        return n
"#
        );
        assert_eq!(lent(&pool, ("Pool", "count")), BTreeMap::new(), "{escape}");
    }
}

/// A closure in the body whose only read of the parameter's spelling is a
/// name a match arm binds does not capture the parameter, which still lends.
#[test]
fn a_match_binding_spelled_like_the_parameter_inside_a_closure_leaves_it_lending() {
    let pool = r#"
fn spare_conn() Conn?
    return None

class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn count(f fn(Conn) bool) int
        let spare = fn() int: match spare_conn()
            Some(f): f.id
            None: 0
        var n = spare()
        for c in self.items
            if f(c): n += 1
        return n
"#;
    assert_eq!(lent(pool, ("Pool", "count")), at(0, &[0]));
}

#[test]
fn an_override_owning_what_its_base_lends_makes_the_hierarchy_own_it() {
    let classes = r#"
class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn each(f fn(Conn))
        for c in self.items
            f(c)

class Fresh extends Pool
    fn init()
        super.init()
    fn each(f fn(Conn))
        f(Conn(7))
"#;
    for owner in ["Pool", "Fresh"] {
        assert_eq!(lent(classes, (owner, "each")), BTreeMap::new(), "{owner}");
    }
}

#[test]
fn an_override_lending_what_its_base_lends_keeps_the_hierarchy_lending() {
    let classes = r#"
class Pool
    var items List<Conn>
    fn init()
        self.items = List<Conn>()
    fn each(f fn(Conn))
        for c in self.items
            f(c)

class Logged extends Pool
    fn init()
        super.init()
    fn each(f fn(Conn))
        println("each")
        for c in self.items
            f(c)
"#;
    for owner in ["Pool", "Logged"] {
        assert_eq!(lent(classes, (owner, "each")), at(0, &[0]), "{owner}");
    }
}
