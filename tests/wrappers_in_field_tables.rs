// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]
use graphql_turbo::*;
/// Every wrapper there is, around each other.
#[test]
fn wrappers() {
    use std::sync::Arc;

    #[derive(SimpleObject)]
    struct Wrapped<'a> {
        list: Vec<Option<Arc<Box<i32>>>>,
        text: Arc<str>,
        more: Option<Box<Vec<Arc<str>>>>,
        by: &'a Option<Box<&'a str>>,
        same: Arc<Option<Option<u8>>>,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn wrapped<'a>(&self, ctx: &Context<'a>) -> Wrapped<'a> {
            Wrapped {
                list: vec![Some(Arc::new(Box::new(1))), None],
                text: "a".into(),
                more: Some(Box::new(vec!["b".into(), "c".into()])),
                by: ctx.data_unchecked::<Option<Box<&'static str>>>(),
                same: Arc::new(Some(Some(5))),
            }
        }
    }

    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .data(Some(Box::new("d")))
        .finish()
        .unwrap();
    let query = "{ wrapped { list text more by same } }";
    let response = futures_util::FutureExt::now_or_never(schema.execute(query)).unwrap();
    assert_eq!(
        response.into_result().unwrap().data,
        value!({"wrapped": {"list": [1, null], "text": "a", "more": ["b", "c"], "by": "d", "same": 5}})
    );
}
