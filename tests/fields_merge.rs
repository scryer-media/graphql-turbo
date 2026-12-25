// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

#[tokio::test]
pub async fn test_field_merge() {
    struct Query;

    #[Object]
    impl Query {
        async fn value1(&self) -> i32 {
            1
        }

        async fn value2(&self) -> i32 {
            2
        }

        async fn value3(&self) -> i32 {
            3
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"
        {
            value1
            ... { value2 }
            ... A
        }

        fragment A on Query {
            value3
        }
    "#;
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "value1": 1,
            "value2": 2,
            "value3": 3,
        })
    );
}

#[tokio::test]
pub async fn test_field_object_merge() {
    #[derive(SimpleObject)]
    struct MyObject {
        a: i32,
        b: i32,
        c: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn obj(&self) -> MyObject {
            MyObject { a: 1, b: 2, c: 3 }
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"
        {
            obj { a }
            ... { obj { b } }
            ... A
        }

        fragment A on Query {
            obj { c }
        }
    "#;
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "obj": {
                "a": 1,
                "b": 2,
                "c": 3,
            }
        })
    );
}

#[tokio::test]
pub async fn test_field_object_merge2() {
    #[derive(SimpleObject)]
    struct MyObject {
        a: i32,
        b: i32,
        c: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn obj(&self) -> Vec<MyObject> {
            vec![MyObject { a: 1, b: 2, c: 3 }, MyObject { a: 4, b: 5, c: 6 }]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"
        {
            obj { a }
            obj { b }
        }
    "#;
    assert_eq!(
        schema.execute(query).await.data,
        value!({
            "obj": [
                { "a": 1, "b": 2 },
                { "a": 4, "b": 5 },
            ]
        })
    );
}

#[tokio::test]
pub async fn test_field_nested_list_merge() {
    #[derive(SimpleObject)]
    struct MyObject {
        a: i32,
        b: i32,
        c: i32,
    }

    struct Query;

    #[Object]
    impl Query {
        async fn obj(&self) -> Vec<Vec<MyObject>> {
            vec![
                vec![MyObject { a: 1, b: 2, c: 3 }, MyObject { a: 4, b: 5, c: 6 }],
                vec![MyObject { a: 7, b: 8, c: 9 }],
            ]
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"
        {
            obj { a }
            ... { obj { b } }
            ... A
        }

        fragment A on Query {
            obj { c }
        }
    "#;
    let res = schema.execute(query).await;
    assert!(res.errors.is_empty());
    assert_eq!(
        res.data,
        value!({
            "obj": [
                [
                    { "a": 1, "b": 2, "c": 3 },
                    { "a": 4, "b": 5, "c": 6 },
                ],
                [
                    { "a": 7, "b": 8, "c": 9 },
                ],
            ]
        })
    );
}

/// Each fragment spreads the next one twice, so the last one is reached by 2^60
/// ways. What a fragment asks for goes into a selection once.
#[tokio::test]
async fn a_fragment_is_followed_once() {
    struct Query;

    #[Object]
    impl Query {
        async fn value(&self) -> i32 {
            7
        }

        async fn query(&self) -> Query {
            Query
        }
    }

    let levels: String = (0..60)
        .map(|n| format!("fragment F{n} on Query {{ ...F{0} ...F{0} }} ", n + 1))
        .collect();
    let query = format!(
        "{{ query {{ ...F0 ... {{ ...F0 }} }} }} {levels} fragment F60 on Query {{ value }}"
    );
    let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
        .limit_recursive_depth(100)
        .limit_selections(usize::MAX)
        .finish()
        .unwrap();
    let response = schema.execute(query).await.into_result().unwrap();
    assert_eq!(response.data, value!({ "query": { "value": 7 } }));
}
