// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! A request that says something twice.
#![cfg(feature = "resolvers")]

use graphql_turbo::*;

#[test]
fn a_member_that_comes_twice_is_refused() {
    use graphql_turbo_value::json;
    for text in [
        r#"{"query":"{ seen }","query":"{ fails }"}"#,
        r#"{"query":"{ seen }","operationName":"a","operationName":"b"}"#,
        r#"{"query":"{ seen }","variables":{"a":1},"variables":{"a":2}}"#,
        r#"{"query":"{ seen }","extensions":{},"extensions":{"a":1}}"#,
    ] {
        assert!(json::from_str::<Request>(text).is_err(), "{text}");
        assert!(json::from_str::<BatchRequest>(text).is_err(), "{text}");
        assert!(json::from_str::<BatchRequest>(&format!("[{text}]")).is_err());
    }
}

#[test]
fn a_query_string_is_read_once() {
    use graphql_turbo::http::{RequestOptions, parse_query_string};
    for text in [
        "query={a}&query={b}",
        "query={a}&variables={}&variables={}",
        "query={a}&operationName=a&operationName=b",
        "query={a}&extensions={}&extensions={}",
        "query={a}&variables=%7B",
        "query={a}&variables=[1]",
        "",
        "Query={a}",
    ] {
        assert!(
            parse_query_string(text, &RequestOptions::default()).is_err(),
            "{text}"
        );
    }
    let request = parse_query_string(
        "query=%7Ba%zz%7D+%+%2&x=1&x=2&variables=%7B%22a%22:1%7D",
        &RequestOptions::default(),
    );
    let request = request.unwrap();
    assert_eq!(request.query, "{a%zz} % %2");
    assert_eq!(request.variables.get("a"), Some(&value!(1)));
    assert!(request.queries_only);
}
