// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the crate has can be used.

use gql::{EmptyMutation, Schema};
use graphql_turbo_consumer as consumer;

#[test]
fn all_schemas() -> Result<(), gql::SchemaError> {
    let sdl = consumer::schema()?.sdl();
    for text in [
        "scalar DayNumber",
        "union FoundMore = Thing | Loud | Nothing",
        "TINY",
    ] {
        assert!(sdl.contains(text), "{text}: {sdl}");
    }
    assert!(
        consumer::shadow::schema()?
            .sdl()
            .contains("type ListOfParts")
    );
    let odd = Schema::new(
        consumer::odd_names::Other(1),
        EmptyMutation,
        consumer::odd_names::OddEvents,
    )?
    .sdl();
    assert!(odd.contains("self: Int!"), "{odd}");
    let entities = Schema::build(
        consumer::odd_names::Entities,
        EmptyMutation,
        gql::EmptySubscription,
    )
    .directive(consumer::odd_names::r#final)
    .finish()?
    .sdl();
    assert!(entities.contains("directive @final on FIELD"), "{entities}");
    assert!(entities.contains("count: Int! @static"), "{entities}");
    let made = Schema::new(consumer::made::Query, EmptyMutation, consumer::made::Events)?;
    assert!(made.sdl().contains("type MadeByMacro"));
    Ok(())
}

#[cfg(feature = "resolvers")]
#[tokio::test(flavor = "current_thread")]
async fn odd_names_reach_the_resolvers() -> Result<(), Box<dyn std::error::Error>> {
    use gql::{EmptySubscription, Request, futures_util::StreamExt};

    let schema = Schema::build(
        consumer::odd_names::Entities,
        EmptyMutation,
        EmptySubscription,
    )
    .directive(consumer::odd_names::odd)
    .finish()?;
    let answer = schema
        .execute(
            r#"{ count @odd(ctx: 1, directive: 2, registry: "a")
                _entities(representations: [{ __typename: "Other", params: 1, typename: "a", ctx: 2 }]) {
                    ... on Other { ctx type(ctx: 3) derived(ctx: 4) size(ctx: 5) loop { ctx } }
                } }"#,
        )
        .await;
    assert_eq!(
        serde_json::to_value(&answer)?,
        serde_json::json!({ "data": {
            "count": 1,
            "_entities": [{ "ctx": 3, "type": true, "derived": 4, "size": 5, "loop": { "ctx": 3 } }],
        } })
    );

    let schema = Schema::new(
        consumer::odd_names::Other(1),
        EmptyMutation,
        consumer::odd_names::OddEvents,
    )?;
    let query = r#"{ odd(value: {}, type: SOME, name: { ok: true }, err: 1, parent: 1, registry: 1,
        gql: 1, rawValue: []) { __typename } }"#;
    let answer = serde_json::to_value(schema.execute(query).await)?;
    assert!(answer.to_string().contains("1 is odd"), "{answer}");
    let request =
        Request::new("subscription { match(ctx: 7, value: 8, stream: 9, name: \"abc\") }");
    let events: Vec<_> = schema.execute_stream(request).collect().await;
    assert_eq!(
        serde_json::to_value(events)?,
        serde_json::json!([{ "data": { "match": 7 } }, { "data": { "match": 8 } }, { "data": { "match": 9 } }])
    );
    Ok(())
}
