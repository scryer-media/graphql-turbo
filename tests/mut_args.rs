// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
#![allow(clippy::uninlined_format_args)]

use graphql_turbo::*;

#[tokio::test]
pub async fn test_mut_args() {
    struct Query;

    #[Object]
    impl Query {
        async fn test(&self, mut a: i32, mut b: String) -> String {
            a += 1;
            b += "a";
            format!("{}{}", a, b)
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .finish()
        .unwrap();
    assert_eq!(
        schema.execute("{ test(a: 10, b: \"abc\") }").await.data,
        value!({
            "test": "11abca"
        })
    );
}
