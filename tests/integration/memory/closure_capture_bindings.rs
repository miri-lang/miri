// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

//! A closure does not own what it captures, so handing a capture to a keeper
//! inside its body is refused. What a read captures is decided by the binding
//! the read names, never by its spelling: a local of the body, or a name a
//! match arm binds, spelled like a capture is the body's own value, and the
//! body may hand it on.

use super::super::utils::*;

const HANDLE: &str = r#"
class Handle
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"dropped {self.id}")

fn keep(h Handle) Handle
    return h

fn find(id int) Handle?
    return Handle(id)

fn run(g fn())
    g()
"#;

fn with_handle(program: &str) -> String {
    format!("{HANDLE}\n{program}")
}

/// Asserts `program` prints `expected` with each hook running once: under
/// the hook check, and exactly under the heap guard.
fn assert_each_hook_runs_once(program: &str, expected: &str) {
    let program = with_handle(program);
    assert_hook_check_output(&program, expected);
    assert_heap_guard_output(&program, expected);
}

/// Asserts `program` is refused at `marker` for handing on a capture.
fn assert_capture_refused_at(program: &str, marker: &str) {
    let refusal = assert_refused_at(&with_handle(program), "MER_OWN_005", marker);
    assert!(
        (refusal.message).contains("'h' is captured by the closure"),
        "{refusal:#?}"
    );
}

/// A local of the closure's body spelled like a name the body also reads
/// from the scope around it is the body's own: handing it to a keeper is
/// accepted, and the captured value is released with the closure.
#[test]
fn a_local_shadowing_a_capture_is_handed_to_a_keeper() {
    assert_each_hook_runs_once(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        println(f"{h.id}")
        let h = Handle(2)
        let k = keep(h)
        println(f"{k.id}")
    run(f)
    println("after")
"#,
        "1\n2\ndropped 2\nafter\ndropped 1",
    );
}

/// A name a match arm binds, spelled like a capture of the closure, is the
/// arm's payload: handing it to a keeper is accepted.
#[test]
fn a_match_binding_shadowing_a_capture_is_handed_to_a_keeper() {
    assert_each_hook_runs_once(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        println(f"{h.id}")
        match find(2)
            Some(h): println(f"kept {keep(h).id}")
            None: println("none")
    run(f)
    println("after")
"#,
        "1\nkept 2\ndropped 2\nafter\ndropped 1",
    );
}

/// A closure that never reads the scope's binding, only a match binding of
/// the same spelling, captures nothing: the scope's value stays usable after
/// the closure is created.
#[test]
fn a_match_binding_spelled_like_an_unread_binding_takes_nothing_from_the_scope() {
    assert_each_hook_runs_once(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        match find(2)
            Some(h): println(f"kept {keep(h).id}")
            None: println("none")
    run(f)
    println(f"after {h.id}")
"#,
        "kept 2\ndropped 2\nafter 1\ndropped 1",
    );
}

/// A local of a type parameter spelled like a value of that type the body
/// also captures is the body's own at every copy: handed to a keeper where
/// the type is a resource, it is accepted, and each value's hook runs once.
#[test]
fn a_local_of_a_type_parameter_shadowing_a_capture_is_handed_to_a_keeper() {
    assert_each_hook_runs_once(
        r#"
fn keep_any<T>(x T) T
    return x

fn look<T>(_x T)
    println("looked")

fn hold<T>(x T, y T)
    let f = fn(z T)
        look(x)
        let x = z
        let k = keep_any(x)
        look(k)
    f(y)

fn main()
    hold(Handle(1), Handle(2))
    println("after")
"#,
        "looked\nlooked\ndropped 2\ndropped 1\nafter",
    );
}

/// A capture handed to a keeper is still refused.
#[test]
fn a_capture_handed_to_a_keeper_is_refused() {
    assert_capture_refused_at(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        println(f"{h.id}")
        let k = keep(h)
        println(f"{k.id}")
    run(f)
"#,
        "let k = keep(h)",
    );
}

const RECEIVER_BASES: &str = r#"
struct Shelf
    slot Base?

class Base
    public var id int
    fn init(id int)
        self.id = id
    fn drop(self)
        println(f"closed {self.id}")
    fn ident() int
        return self.id
    fn put_on() int
        let _shelf = Shelf(slot: Some(self))
        return 0
"#;

fn with_receiver_bases(program: &str) -> String {
    format!("{RECEIVER_BASES}\n{program}")
}

/// A closure reading the receiver only through `super` captures it as one
/// naming `self` does: a method keeping that closure hands its receiver to
/// it, so a later read of the receiver is refused.
#[test]
fn a_kept_closure_reading_the_receiver_through_super_takes_it_from_the_method() {
    let program = with_receiver_bases(
        r#"
struct Keep
    f fn() int

class Derived extends Base
    fn init(id int)
        super.init(id)
    fn stash() Keep
        let k = Keep(f: fn() int: super.ident())
        println(f"{self.id} read after")
        return k

fn main()
    let d = Derived(1)
    println(f"{d.stash().f()}")
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_003", "read after");
    assert!(
        (refusal.message).contains("'self' was consumed by 'a closure that captures it'"),
        "{refusal:#?}"
    );
}

/// A closure body handing the receiver it reads through `super` to a base
/// method keeping it hands on a capture, which is refused.
#[test]
fn a_closure_handing_the_receiver_it_reads_through_super_to_a_keeper_is_refused() {
    let program = with_receiver_bases(
        r#"
class Derived extends Base
    fn init(id int)
        super.init(id)
    fn relay()
        let f = fn() int: super.put_on()
        println(f"{f()}")

fn main()
    let d = Derived(1)
    d.relay()
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_005", "super.put_on()");
    assert!(
        (refusal.message).contains("'self' is captured by the closure"),
        "{refusal:#?}"
    );
}

/// A closure reading the receiver through `super` and lent to a call that
/// only runs it leaves the receiver the method's: it stays readable after,
/// and its hook runs once, where its owner ends.
#[test]
fn a_lent_closure_reading_the_receiver_through_super_leaves_it_usable() {
    let program = with_receiver_bases(
        r#"
fn call(g fn() int) int
    return g()

class Derived extends Base
    fn init(id int)
        super.init(id)
    fn show() int
        let n = call(fn() int: super.ident())
        return n + self.id

fn main()
    let d = Derived(1)
    println(f"{d.show()}")
    println(f"{d.show()}")
    println("end")
"#,
    );
    assert_hook_check_output(&program, "2\n2\nend\nclosed 1");
    assert_heap_guard_output(&program, "2\n2\nend\nclosed 1");
}

/// Asserts `program`, written beside the receiver fixtures, prints
/// `expected` with each hook running once: under the hook check, and exactly
/// under the heap guard.
fn assert_receiver_hook_runs_once(program: &str, expected: &str) {
    let program = with_receiver_bases(program);
    assert_hook_check_output(&program, expected);
    assert_heap_guard_output(&program, expected);
}

const STASHING_DERIVED: &str = r#"
struct Keep
    f fn() int

class Derived extends Base
    fn init(id int)
        super.init(id)
    fn stash() Keep
        let k = Keep(f: fn() int: super.ident())
        println("stashed")
        return k
"#;

/// A method keeping, in the value it returns, a closure that reads the
/// receiver only through `super` keeps its receiver: the caller's binding is
/// the closure's, and the hook runs once, where the closure's holder ends.
#[test]
fn a_closure_reading_the_receiver_through_super_kept_in_a_returned_value_takes_it() {
    assert_receiver_hook_runs_once(
        &format!(
            "{STASHING_DERIVED}\n{}",
            r#"
fn main()
    let d = Derived(1)
    let k = d.stash()
    println("after stash")
    println(f"{k.f()}")
    println("end")
"#
        ),
        "stashed\nafter stash\n1\nend\nclosed 1",
    );
}

/// The caller's binding a method keeps in such a closure cannot be read
/// after the call.
#[test]
fn a_receiver_kept_by_a_closure_reading_it_through_super_cannot_be_used_after_the_call() {
    let program = with_receiver_bases(&format!(
        "{STASHING_DERIVED}\n{}",
        r#"
fn main()
    let d = Derived(1)
    let k = d.stash()
    println(f"{d.id}")
    println(f"{k.f()}")
"#
    ));
    let refusal = assert_refused_at(&program, "MER_OWN_003", "println(f\"{d.id}\")");
    assert!(
        (refusal.message).contains("'d' was consumed by 'Derived.stash'"),
        "{refusal:#?}"
    );
}

/// Asserts that a method returning `closure`, a closure over its receiver,
/// keeps the receiver: the hook runs once, after the closure's last call.
fn assert_returned_closure_takes_the_receiver(closure: &str) {
    assert_receiver_hook_runs_once(
        &format!(
            r#"
class Derived extends Base
    fn init(id int)
        super.init(id)
    fn later(flag bool) fn() int
        return {closure}

fn main()
    let f = if true
        let d = Derived(1)
        d.later(true)
    else
        fn() int: 0
    println("after scope")
    println(f"{{f()}}")
    println("end")
"#
        ),
        "after scope\n1\nend\nclosed 1",
    );
}

/// A returned closure reading the receiver only through `super` keeps it.
#[test]
fn a_returned_closure_reading_the_receiver_through_super_takes_it() {
    assert_returned_closure_takes_the_receiver("fn() int: super.ident()");
}

/// A returned closure reading the receiver through `super` inside a
/// conditional expression keeps it.
#[test]
fn a_returned_closure_reading_the_receiver_through_super_in_a_conditional_takes_it() {
    assert_returned_closure_takes_the_receiver("fn() int: super.ident() if flag else 0");
}

/// A returned closure naming `self` inside a conditional expression keeps
/// the receiver, as one naming it at the top of its body does.
#[test]
fn a_returned_closure_naming_self_in_a_conditional_takes_the_receiver() {
    assert_returned_closure_takes_the_receiver("fn() int: self.ident() if flag else 0");
}

/// A returned closure reading the receiver through `super` in a statement
/// of a block body keeps it.
#[test]
fn a_returned_closure_reading_the_receiver_through_super_in_a_block_body_takes_it() {
    assert_returned_closure_takes_the_receiver(
        "fn() int\n            if flag\n                return super.ident()\n            return 0",
    );
}

/// Past the block a shadowing local is declared in, the name reads the
/// capture again, and handing it on there is refused.
#[test]
fn a_capture_read_past_the_block_of_a_shadowing_local_is_refused() {
    assert_capture_refused_at(
        r#"
fn main()
    let h = Handle(1)
    let f = fn()
        if h.id > 0
            let h = Handle(2)
            println(f"{keep(h).id}")
        println(f"{keep(h).id} again")
    run(f)
"#,
        "again",
    );
}

/// Asserts that `later`, declared by `declarations` to take a `Handle` and
/// return a closure, keeps nothing of the caller's binding: it is read after
/// the call and released where the caller returns, before the closure,
/// called after that, prints `called`.
fn assert_returned_closure_leaves_the_argument(declarations: &str, called: &str) {
    assert_each_hook_runs_once(
        &format!(
            r#"
{declarations}
fn build() fn() int
    let h = Handle(1)
    let g = later(h)
    println(f"after {{h.id}}")
    return g

fn main()
    let g = build()
    println(f"{{g()}}")
"#
        ),
        &format!("after 1\ndropped 1\n{called}"),
    );
}

/// A function returning a closure whose only read of the parameter's
/// spelling is a name a match arm binds keeps nothing of the parameter: the
/// caller's binding stays usable after the call, and each hook runs once.
#[test]
fn a_returned_closure_reading_only_a_match_binding_spelled_like_a_parameter_leaves_it() {
    assert_returned_closure_leaves_the_argument(
        r#"
fn later(h Handle) fn() int
    return fn() int: match find(2)
        Some(h): h.id
        None: 0
"#,
        "dropped 2\n2",
    );
}

/// A name bound inside a tuple nested in an arm's payload, or written `var`,
/// is the arm's own as a plain name is: the returned closure keeps nothing
/// of the parameter it is spelled like.
#[test]
fn a_returned_closure_reading_only_nested_and_var_match_bindings_leaves_the_parameter() {
    assert_returned_closure_leaves_the_argument(
        r#"
fn pair(id int) (Handle, int)?
    return (Handle(id), id)

fn later(h Handle) fn() int
    return fn() int
        var total = match pair(2)
            Some((h, n)): h.id + n
            None: 0
        var spare = find(3)
        match spare
            Some(var h): total += h.id
            None: total += 0
        return total
"#,
        "dropped 2\ndropped 3\n7",
    );
}

/// An arm binding the parameter's spelling does not hide a read of the
/// parameter in another arm: the returned closure keeps it, so the caller's
/// binding cannot be read after the call.
#[test]
fn a_returned_closure_reading_the_parameter_in_another_arm_takes_it() {
    let program = with_handle(
        r#"
fn later(h Handle) fn() int
    return fn() int: match find(2)
        Some(h): h.id
        None: h.id

fn main()
    let h = Handle(1)
    let g = later(h)
    println(f"{g()}")
    println(f"after {h.id}")
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_003", "after");
    assert!(
        (refusal.message).contains("'h' was consumed by 'later'"),
        "{refusal:#?}"
    );
}

/// An arm binding the parameter's spelling does not hide a read of the
/// parameter in the matched value: the returned closure keeps it.
#[test]
fn a_returned_closure_reading_the_parameter_in_the_matched_value_takes_it() {
    let program = with_handle(
        r#"
fn later(h Handle) fn() int
    return fn() int: match find(h.id)
        Some(h): h.id
        None: 0

fn main()
    let h = Handle(1)
    let g = later(h)
    println(f"{g()}")
    println(f"after {h.id}")
"#,
    );
    let refusal = assert_refused_at(&program, "MER_OWN_003", "after");
    assert!(
        (refusal.message).contains("'h' was consumed by 'later'"),
        "{refusal:#?}"
    );
}

const TICKER: &str = r#"
class Ticker
    count int
    on_tick fn() int

fn zero() int
    return 0

fn spare() Ticker?
    return Ticker(count: 5, on_tick: zero)
"#;

/// A closure stored in a field of an object, reading only a match binding
/// spelled like the object, does not capture the object, so the store
/// closes no reference cycle and is accepted.
#[test]
fn a_closure_reading_only_a_match_binding_spelled_like_the_object_it_is_stored_in_is_accepted() {
    let program = format!(
        "{TICKER}\n{}",
        r#"
fn main()
    var t = Ticker(count: 1, on_tick: zero)
    t.on_tick = fn() int: match spare()
        Some(t): t.count
        None: 0
    println(f"{t.on_tick()} {t.count}")
"#
    );
    assert_hook_check_output(&program, "5 1");
    assert_heap_guard_output(&program, "5 1");
}

/// The same closure reading the object itself in another arm captures it,
/// and the store is refused as a reference cycle.
#[test]
fn a_closure_reading_the_object_in_another_arm_stored_in_its_field_is_refused() {
    let program = format!(
        "{TICKER}\n{}",
        r#"
fn main()
    var t = Ticker(count: 1, on_tick: zero)
    t.on_tick = fn() int: match spare()
        Some(t): t.count
        None: t.count
    println(f"{t.on_tick()}")
"#
    );
    assert_compiler_error(
        &program,
        "the closure captures 't' and is stored in 't.on_tick'",
    );
}
