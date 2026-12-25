// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use ::http::HeaderValue;
use graphql_turbo::*;

#[tokio::test]
pub async fn test_http_headers() {
    #[derive(Default)]
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self, ctx: &Context<'_>) -> i32 {
            ctx.insert_http_header("A", "1");
            10
        }

        async fn err(&self, ctx: &Context<'_>) -> Result<i32> {
            ctx.insert_http_header("A", "1");
            Err("error".into())
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let resp = schema.execute("{ value }").await;
    assert_eq!(
        resp.http_headers.get("A"),
        Some(&HeaderValue::from_static("1"))
    );

    let resp = schema.execute("{ err }").await;
    assert_eq!(
        resp.http_headers.get("A"),
        Some(&HeaderValue::from_static("1"))
    );
}
