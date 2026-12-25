// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![no_main]
//! The whole way of a request: its body, the rules, the resolvers and the response.
//! See `shapes::body` for what the data is.

mod shapes;

use libfuzzer_sys::fuzz_target;
use serde_json::Value;

/// Asserts that a response is as the specification says.
fn check(response: &Value) {
    let members = response.as_object().unwrap();
    let data = members.get("data");
    let errors = members
        .get("errors")
        .map(|errors| errors.as_array().unwrap());
    assert!(errors.is_none_or(|errors| !errors.is_empty()), "{response}");
    // It is null if an error went up to the root.
    assert!(
        data.is_none_or(|data| data.is_object() || data.is_null()),
        "{response}"
    );
    if data.is_none_or(Value::is_null) {
        assert!(errors.is_some(), "{response}");
    }
    for error in errors.into_iter().flatten() {
        assert!(error["message"].is_string(), "{response}");
        let Some(path) = error.get("path") else {
            continue;
        };
        let path = path.as_array().unwrap();
        assert!(!path.is_empty(), "{response}");
        let mut at = data;
        for (depth, step) in path.iter().enumerate() {
            // The error took what was there with it, from here on.
            let Some(value) = at.filter(|value| !value.is_null()) else {
                break;
            };
            let next = match step {
                Value::String(name) => value.get(name),
                step => value.get(usize::try_from(step.as_u64().unwrap()).unwrap()),
            };
            assert!(next.is_some(), "{path:?} ends at {depth} in {response}");
            at = next;
        }
        assert!(
            at.is_none_or(Value::is_null),
            "{path:?} has a value in {response}"
        );
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(texts) = shapes::respond(data) else {
        return;
    };
    for text in texts {
        match serde_json::from_str::<Value>(&text).unwrap() {
            Value::Array(responses) => responses.iter().for_each(check),
            response => check(&response),
        }
    }
});
