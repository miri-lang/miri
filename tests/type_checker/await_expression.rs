// SPDX-License-Identifier: Apache-2.0
// Copyright (c) Viacheslav Shynkarenko

use super::utils::{
    type_checker_error_test, type_checker_error_with_help_test, type_checker_errors,
};

/// Nothing a program writes produces a value an `await` could wait for, and
/// no backend compiles one, so every `await` of a `Future` is refused.
const NOTHING_TO_AWAIT: &str =
    "'await' has nothing to wait for: no expression produces a value that can be awaited";
const DROP_THE_AWAIT: &str = "remove `await`";

#[test]
fn test_await_future_variable_is_refused() {
    type_checker_error_with_help_test(
        "
let f Future<int>
await f
",
        NOTHING_TO_AWAIT,
        DROP_THE_AWAIT,
    );
}

#[test]
fn test_await_nested_future_is_refused() {
    type_checker_error_test(
        "
let f Future<Future<String>>
await await f
",
        NOTHING_TO_AWAIT,
    );
}

#[test]
fn test_await_non_future_error() {
    type_checker_error_test(
        "
let x = 10
await x
",
        "Await requires a Future",
    );
}

#[test]
fn test_await_function_call_is_refused() {
    type_checker_error_test(
        "
fn get_future() Future<int>
    let f Future<int>
    return f

await get_future()
",
        NOTHING_TO_AWAIT,
    );
}

#[test]
fn test_await_in_async_function_is_refused() {
    type_checker_error_with_help_test(
        "
async fn process(f Future<int>) int
    await f

let x Future<int>
process(x)
",
        NOTHING_TO_AWAIT,
        DROP_THE_AWAIT,
    );
}

/// The refused `await` keeps the type of what it would have waited for, so
/// the expression around it reports nothing further.
#[test]
fn test_refused_await_is_the_only_error_around_it() {
    let programs = [
        "let f Future<int>\nlet x = (await f) + 1\n",
        "let f Future<List<int>>\nlet x List<int> = await f\n",
        "let f Future<Map<String, int>>\nlet x Map<String, int> = await f\n",
        "let f Future<int?>\nlet x int? = await f\n",
        "struct User\n    name String\n\nlet f Future<User>\nlet x User = await f\n",
        "let f Future<bool>\nlet x = 1 if await f else 0\n",
        "let f Future<bool>\nwhile await f\n    break\n",
    ];
    for source in programs {
        let errors = type_checker_errors(source);
        assert_eq!(errors.len(), 1, "{source}: {errors:#?}");
        assert!(
            errors[0].contains(NOTHING_TO_AWAIT),
            "{source}: {errors:#?}"
        );
    }
}

#[test]
fn test_await_in_non_async_function_error() {
    // Await inside a non-async function is not allowed
    type_checker_error_test(
        "
fn process(f Future<int>) int
    await f

let x Future<int>
process(x)
",
        "'await' can only be used in async functions or at the top level",
    );
}
